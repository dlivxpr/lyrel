//! Full Session FS RPC service (`10` inbound / `11` outbound) with optimistic locking,
//! atomic permission-preserving writes, CRUD operations, `$LYREL_HOME` secret / traversal /
//! symlink hard-rejection, and real-time `fs.file.update` subscriptions backed by
//! [`FileObserverService`] and session `owned_subscriptions`.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::{DateTime, SecondsFormat, Utc};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::session::fs::{
    FileEntryCreateRequest, FileEntryRenameRequest, FileExplorerRequest, FilePathRequest,
    FileSubscribeRequest, FileUnsubscribeRequest, FileUploadRequest, FileWriteRequest, FsInbound,
    FsOutbound,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::atomic_fs::{ATOMIC_RETRY_BUDGET, ATOMIC_RETRY_STEP, is_retryable_windows_error};
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard, MAX_FILE_NAME_BYTES,
    has_forbidden_relative_syntax, is_symlink_or_reparse, relative_inside_root,
    resolve_best_effort, validate_safe_file_name,
};
use crate::file_observer::{
    FileObservationPrecision, FileObserverError, FileObserverEvent, FileObserverService,
    IgnoreRules, SubscribeOptions, SubscriptionId as ObserverSubscriptionId,
};
use crate::file_transfer::{FileTransferError, MAX_SMALL_FILE_UPLOAD_BYTES};
use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::{OwnedSubscriptionHandle, SourceId};
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Stable error code returned when `fs.file.write.request` optimistic locking detects
/// an external modification or deletion.
pub const CODE_STALE_WRITE_CONFLICT: &str = "stale_write_conflict";

/// Default maximum bytes returned by `file_explorer_request` in `"file"` mode (`16 MiB`).
pub const DEFAULT_FILE_READ_MAX_BYTES: u64 = MAX_SMALL_FILE_UPLOAD_BYTES as u64;

/// Maximum copy suffix attempts when duplicating an entry.
const MAX_DUPLICATE_ATTEMPTS: usize = 1000;

/// Internal error returned by blocking filesystem helpers.
#[derive(Debug)]
struct FsOpError {
    code: &'static str,
    message: String,
}

impl FsOpError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn forbidden(message: impl Into<String>) -> Self {
        Self::new(CODE_PATH_FORBIDDEN, message)
    }

    fn from_io(err: io::Error) -> Self {
        let code = match err.kind() {
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::AlreadyExists => "already_exists",
            io::ErrorKind::PermissionDenied => "permission_denied",
            _ => "io_error",
        };
        Self::new(code, err.to_string())
    }
}

/// Computes a deterministic SHA-256 revision tag matching `ifRevision` and `expectedRevision`.
pub fn compute_file_revision(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{:x}", hasher.finalize())
}

/// Formats a filesystem `modified` timestamp as ISO-8601 UTC with millisecond precision.
pub fn format_modified_at(meta: &fs::Metadata) -> String {
    meta.modified()
        .map(|st| DateTime::<Utc>::from(st).to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|_| Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn is_binary_bytes(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}

fn guess_mime_type(path: &Path, is_binary: bool) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("md" | "markdown") => "text/markdown; charset=utf-8",
        Some("txt" | "log") => "text/plain; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("rs") => "text/x-rust; charset=utf-8",
        Some("ts") => "text/typescript; charset=utf-8",
        Some("tsx") => "text/tsx; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "application/javascript; charset=utf-8",
        Some("jsx") => "text/jsx; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("yml" | "yaml") => "application/yaml; charset=utf-8",
        Some("toml") => "application/toml; charset=utf-8",
        Some("xml") => "application/xml; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("pdf") => "application/pdf",
        Some("wasm") => "application/wasm",
        _ if is_binary => "application/octet-stream",
        _ => "text/plain; charset=utf-8",
    }
}

fn modified_at_matches(actual: &str, expected: &str) -> bool {
    if actual == expected {
        return true;
    }
    if let (Ok(a), Ok(e)) = (
        DateTime::parse_from_rfc3339(actual),
        DateTime::parse_from_rfc3339(expected),
    ) {
        return a.timestamp_millis() == e.timestamp_millis();
    }
    false
}

fn paths_eq_rel(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn is_ancestor_rel(ancestor: &str, desc: &str) -> bool {
    if ancestor.is_empty() {
        return false;
    }
    if cfg!(windows) {
        let a = ancestor.to_ascii_lowercase();
        let d = desc.to_ascii_lowercase();
        d.starts_with(&a) && d.as_bytes().get(a.len()) == Some(&b'/')
    } else {
        desc.starts_with(ancestor) && desc.as_bytes().get(ancestor.len()) == Some(&b'/')
    }
}

/// Resolves and validates a caller-supplied `cwd` directory against `guard`.
fn resolve_cwd(cwd: &str, guard: &DaemonStateGuard) -> Result<PathBuf, FsOpError> {
    if cwd.trim().is_empty() || cwd.contains('\0') {
        return Err(FsOpError::new("invalid_path", "cwd must be non-empty"));
    }
    let normalized_cwd = if cfg!(windows) {
        cwd.strip_prefix(r"\\?\")
            .filter(|s| !s.starts_with("UNC\\"))
            .unwrap_or(cwd)
    } else {
        cwd
    };
    let raw = Path::new(normalized_cwd);
    if raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(FsOpError::forbidden("cwd must not contain '..' traversal"));
    }
    if guard.is_path_refused(raw, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }
    let canon = fs::canonicalize(raw).map_err(FsOpError::from_io)?;
    let resolved = resolve_best_effort(&canon);
    if !resolved.is_dir() {
        return Err(FsOpError::new("not_a_directory", "cwd is not a directory"));
    }
    if guard.is_path_refused(&resolved, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }
    Ok(resolved)
}

/// Validates a relative path strictly inside `root`, rejecting traversal, NUL, backslashes,
/// absolute prefixes, `$LYREL_HOME` secrets, `client-keypair.json*`, and symlink escapes.
///
/// When `allow_empty` is `true`, `""` / `"."` resolves to `root`.
/// When `forbid_target_symlink` is `true`, the final component itself must not be a symlink or
/// reparse point.
fn resolve_relative_inside_cwd(
    root: &Path,
    raw_rel: &str,
    guard: &DaemonStateGuard,
    allow_empty: bool,
    forbid_target_symlink: bool,
) -> Result<(PathBuf, String), FsOpError> {
    let trimmed = raw_rel.trim();
    if trimmed.contains('\0') || trimmed.contains('\\') {
        return Err(FsOpError::forbidden(
            "Path must not contain backslashes or NUL bytes",
        ));
    }
    if has_forbidden_relative_syntax(trimmed) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }
    if trimmed.is_empty() || trimmed == "." {
        if allow_empty {
            return Ok((root.to_path_buf(), String::new()));
        }
        return Err(FsOpError::new("invalid_path", "path must be non-empty"));
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute()
        || rel_path
            .components()
            .any(|c| matches!(c, Component::RootDir | Component::Prefix(_)))
    {
        return Err(FsOpError::forbidden("Path must be relative to cwd"));
    }

    let mut clean_parts = Vec::new();
    let mut cur = root.to_path_buf();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => continue,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
            }
            Component::Normal(seg) => {
                let Some(seg_str) = seg.to_str() else {
                    return Err(FsOpError::new("invalid_path", "Invalid UTF-8 path segment"));
                };
                if seg_str.contains('\0') {
                    return Err(FsOpError::forbidden("Path contains NUL byte"));
                }
                clean_parts.push(seg_str.to_owned());
                cur.push(seg);

                if guard.is_path_refused(&cur, false) {
                    return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
                }
                if is_symlink_or_reparse(&cur) {
                    // Reject escaping symlinks anywhere along the path.
                    if let Ok(target) = fs::read_link(&cur) {
                        let resolved_link = if target.is_absolute() {
                            resolve_best_effort(&target)
                        } else {
                            let parent = cur.parent().unwrap_or(root);
                            resolve_best_effort(&parent.join(&target))
                        };
                        if !guard.is_allowed_inside_root(root, &resolved_link, false) {
                            return Err(FsOpError::forbidden("Refusing symlink escape"));
                        }
                    } else if !guard.is_allowed_inside_root(root, &cur, false) {
                        return Err(FsOpError::forbidden("Refusing symlink escape"));
                    }
                }
            }
        }
    }

    if clean_parts.is_empty() {
        if allow_empty {
            return Ok((root.to_path_buf(), String::new()));
        }
        return Err(FsOpError::new("invalid_path", "path must be non-empty"));
    }

    if forbid_target_symlink && is_symlink_or_reparse(&cur) {
        return Err(FsOpError::forbidden("Refusing symlink target"));
    }

    if !guard.is_allowed_inside_root(root, &cur, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }

    let normalized_rel = clean_parts.join("/");
    let resolved_target = resolve_best_effort(&cur);
    let final_path = if forbid_target_symlink {
        cur
    } else {
        resolved_target
    };
    Ok((final_path, normalized_rel))
}

#[derive(Clone, PartialEq, Eq)]
struct FileVersionSnapshot {
    revision: String,
    modified_at: String,
}

struct ActiveFileSub {
    root: PathBuf,
    rel_path: String,
    handle: OwnedSubscriptionHandle,
    sender: OutboundSender,
    active: AtomicBool,
    last_version: Mutex<Option<FileVersionSnapshot>>,
    last_deleted: AtomicBool,
}

struct RootWatchState {
    observer_id: ObserverSubscriptionId,
    subscribers: HashSet<String>,
    ignore_empty: bool,
}

/// Manages real-time `fs.file.subscribe` / `fs.file.unsubscribe` / `fs.file.update`
/// subscriptions multiplexed onto the shared [`FileObserverService`].
pub struct FsFileSubscriptionManager {
    observer: Arc<FileObserverService>,
    guard: Arc<DaemonStateGuard>,
    inner: Arc<Mutex<SubscriptionRegistryInner>>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct SubscriptionRegistryInner {
    by_sub_id: HashMap<String, Arc<ActiveFileSub>>,
    roots: HashMap<PathBuf, RootWatchState>,
}

impl FsFileSubscriptionManager {
    /// Creates a new subscription manager backed by `observer` and guarded by `guard`.
    pub fn new(observer: Arc<FileObserverService>, guard: Arc<DaemonStateGuard>) -> Self {
        Self {
            observer,
            guard,
            inner: Arc::new(Mutex::new(SubscriptionRegistryInner::default())),
            lifecycle_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Registers a file subscription on `root`/`rel_path`, starting (or reusing) a root watcher
    /// in [`FileObserverService`].
    async fn register(
        self: &Arc<Self>,
        root: PathBuf,
        rel_path: String,
        initial_version: Option<FileVersionSnapshot>,
        handle: OwnedSubscriptionHandle,
        sender: OutboundSender,
    ) -> Result<(), FileObserverError> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let sub_id = handle.id().to_owned();
        let active_sub = Arc::new(ActiveFileSub {
            root: root.clone(),
            rel_path: rel_path.clone(),
            handle,
            sender,
            active: AtomicBool::new(true),
            last_deleted: AtomicBool::new(initial_version.is_none()),
            last_version: Mutex::new(initial_version),
        });

        let default_ignore = IgnoreRules::default_workspace();
        let needs_empty_ignore = default_ignore.matches(&rel_path, false);

        enum WatchAction {
            Reuse,
            RelaxIgnore(ObserverSubscriptionId),
            StartNew,
        }

        let action = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match guard.roots.get(&root) {
                Some(rw) if needs_empty_ignore && !rw.ignore_empty => {
                    WatchAction::RelaxIgnore(rw.observer_id)
                }
                Some(_) => WatchAction::Reuse,
                None => WatchAction::StartNew,
            }
        };

        match action {
            WatchAction::Reuse => {}
            WatchAction::RelaxIgnore(obs_id) => {
                self.observer
                    .update_ignore(&obs_id, IgnoreRules::empty())
                    .await?;
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rw) = guard.roots.get_mut(&root) {
                    rw.ignore_empty = true;
                }
            }
            WatchAction::StartNew => {
                let ignore = if needs_empty_ignore {
                    IgnoreRules::empty()
                } else {
                    default_ignore
                };
                let inner_weak = Arc::downgrade(&self.inner);
                let guard_ref = Arc::clone(&self.guard);
                let cb = Arc::new(move |ev: FileObserverEvent| {
                    let Some(inner_arc) = inner_weak.upgrade() else {
                        return;
                    };
                    on_observer_event(ev, inner_arc, Arc::clone(&guard_ref));
                });
                let mut opts = SubscribeOptions::new(root.clone());
                // Use lightweight `Changes` precision for editor file subscriptions so huge repos
                // never fail file watching on the 250k inventory cap.
                opts.precision = FileObservationPrecision::Changes;
                opts.ignore = ignore;
                opts.cancel = CancellationToken::new();
                opts.max_attempts = Some(1);
                let observer_id = self.observer.subscribe(opts, cb).await?;
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.roots.insert(
                    root.clone(),
                    RootWatchState {
                        observer_id,
                        subscribers: HashSet::new(),
                        ignore_empty: needs_empty_ignore,
                    },
                );
            }
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_sub_id.insert(sub_id.clone(), active_sub);
        if let Some(rw) = guard.roots.get_mut(&root) {
            rw.subscribers.insert(sub_id);
        }
        Ok(())
    }

    /// Synchronously detaches a subscription (invoked from `owned_subscriptions` stop hook on
    /// unsubscribe or WebSocket disconnect). Returns the orphaned observer ID to stop if this was
    /// the last subscriber for its root.
    pub fn detach_sync(&self, sub_id: &str) -> Option<ObserverSubscriptionId> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sub = guard.by_sub_id.remove(sub_id)?;
        sub.active.store(false, Ordering::Release);
        let mut orphaned = None;
        if let Some(rw) = guard.roots.get_mut(&sub.root) {
            rw.subscribers.remove(sub_id);
            if rw.subscribers.is_empty() {
                orphaned = Some(rw.observer_id);
                guard.roots.remove(&sub.root);
            }
        }
        orphaned
    }

    /// Awaited barrier cleanup for explicit `fs.file.unsubscribe.request`.
    pub async fn release_barrier(&self, root_hint: Option<ObserverSubscriptionId>) {
        if let Some(obs_id) = root_hint {
            let _lifecycle = self.lifecycle_lock.lock().await;
            let _ = self.observer.unsubscribe(&obs_id).await;
        }
    }

    /// Cancels and awaits teardown of all file subscriptions & watchers rooted at or inside `cwd`.
    pub async fn unsubscribe_cwd(&self, cwd: &Path) {
        let resolved = fs::canonicalize(cwd)
            .map(|p| resolve_best_effort(&p))
            .unwrap_or_else(|_| resolve_best_effort(cwd));
        let target_key = crate::git_root_watcher::lexical_project_root_key(&resolved);
        let raw_key = crate::git_root_watcher::lexical_project_root_key(cwd);
        let matches_target = |root: &Path| {
            let rk = crate::git_root_watcher::lexical_project_root_key(root);
            [&target_key, &raw_key].into_iter().any(|tk| {
                !tk.is_empty() && (rk == *tk || rk.starts_with(&format!("{tk}/")))
            })
        };

        let _lifecycle = self.lifecycle_lock.lock().await;
        let obs_ids: Vec<ObserverSubscriptionId> = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let matching_roots: Vec<PathBuf> = guard
                .roots
                .keys()
                .filter(|r| matches_target(r))
                .cloned()
                .collect();
            let mut obs_ids = Vec::new();
            for root in matching_roots {
                if let Some(rw) = guard.roots.remove(&root) {
                    for sid in rw.subscribers {
                        if let Some(sub) = guard.by_sub_id.remove(&sid) {
                            sub.active.store(false, Ordering::Release);
                        }
                    }
                    obs_ids.push(rw.observer_id);
                }
            }
            obs_ids
        };
        for obs_id in obs_ids {
            let _ = self.observer.unsubscribe(&obs_id).await;
        }
    }

    /// Returns the number of active file subscriptions across all sessions.
    pub fn active_file_subscription_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_sub_id
            .len()
    }

    /// Looks up the server-assigned subscription ID for an active subscription matching
    /// `id_or_response_id` on `source_id`.
    fn find_sub_for_source(&self, source_id: SourceId, id_or_response_id: &str) -> Option<String> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_sub_id.iter().find_map(|(sid, sub)| {
            if sub.handle.source_id() == source_id
                && (sid == id_or_response_id || sub.handle.response_id() == id_or_response_id)
            {
                Some(sid.clone())
            } else {
                None
            }
        })
    }
}

fn on_observer_event(
    event: FileObserverEvent,
    inner: Arc<Mutex<SubscriptionRegistryInner>>,
    guard: Arc<DaemonStateGuard>,
) {
    let FileObserverEvent::Change {
        root,
        path,
        old_path,
        is_dir,
        ..
    } = event
    else {
        return;
    };

    let targets: Vec<Arc<ActiveFileSub>> = {
        let reg = inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rw) = reg.roots.get(&root) else {
            return;
        };
        rw.subscribers
            .iter()
            .filter_map(|sid| reg.by_sub_id.get(sid).cloned())
            .filter(|sub| {
                if !sub.active.load(Ordering::Acquire) {
                    return false;
                }
                let matches_new = paths_eq_rel(&sub.rel_path, &path)
                    || (is_dir && is_ancestor_rel(&path, &sub.rel_path));
                let matches_old = old_path.as_deref().is_some_and(|old| {
                    paths_eq_rel(&sub.rel_path, old)
                        || (is_dir && is_ancestor_rel(old, &sub.rel_path))
                });
                matches_new || matches_old
            })
            .collect()
    };

    if targets.is_empty() {
        return;
    }

    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };
    rt.spawn(async move {
        for sub in targets {
            if !sub.active.load(Ordering::Acquire) {
                continue;
            }
            let Some(_proof) = sub.handle.delivery_proof() else {
                continue;
            };
            let root_cl = sub.root.clone();
            let rel_cl = sub.rel_path.clone();
            let guard_cl = Arc::clone(&guard);
            let snapshot_res = tokio::task::spawn_blocking(move || {
                read_file_version_checked(&root_cl, &rel_cl, &guard_cl)
            })
            .await;
            let Ok(Ok(maybe_version)) = snapshot_res else {
                continue;
            };
            // Re-check active/ownership right before emitting so unsubscribe barriers never leak.
            if !sub.active.load(Ordering::Acquire) {
                continue;
            }
            if sub.handle.delivery_proof().is_none() {
                continue;
            }

            let changed = match &maybe_version {
                Some(ver) => {
                    sub.last_deleted.store(false, Ordering::Release);
                    let mut last = sub.last_version.lock().unwrap_or_else(|e| e.into_inner());
                    if last.as_ref() == Some(ver) {
                        false
                    } else {
                        *last = Some(ver.clone());
                        true
                    }
                }
                None => {
                    let was_deleted = sub.last_deleted.swap(true, Ordering::AcqRel);
                    let mut last = sub.last_version.lock().unwrap_or_else(|e| e.into_inner());
                    last.take();
                    !was_deleted
                }
            };
            if !changed {
                continue;
            }

            let payload = match maybe_version {
                Some(ver) => json!({
                    "subscriptionId": sub.handle.response_id(),
                    "path": sub.rel_path,
                    "version": {
                        "revision": ver.revision,
                        "modifiedAt": ver.modified_at,
                    }
                }),
                None => json!({
                    "subscriptionId": sub.handle.response_id(),
                    "path": sub.rel_path,
                    "deleted": true,
                    "version": Value::Null,
                }),
            };
            send_session_json_pub(&sub.sender, &FsOutbound::FileUpdate { payload });
        }
    });
}

fn read_file_version_checked(
    root: &Path,
    rel: &str,
    guard: &DaemonStateGuard,
) -> Result<Option<FileVersionSnapshot>, FsOpError> {
    let (target, _) = resolve_relative_inside_cwd(root, rel, guard, false, true)?;
    let meta = match fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FsOpError::from_io(err)),
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let bytes = fs::read(&target).map_err(FsOpError::from_io)?;
    Ok(Some(FileVersionSnapshot {
        revision: compute_file_revision(&bytes),
        modified_at: format_modified_at(&meta),
    }))
}

/// Dispatches all 10 `FsInbound` Session RPCs asynchronously, wrapping blocking FS I/O inside
/// `tokio::task::spawn_blocking`.
#[allow(clippy::too_many_arguments)]
pub async fn handle_fs_message(
    msg: FsInbound,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    match msg {
        FsInbound::FileExplorerRequest(req) => handle_file_explorer(req, state, sender).await,
        FsInbound::FileSubscribeRequest(req) => {
            handle_file_subscribe(
                req,
                source_id,
                ownership,
                client_subscription_id,
                state,
                sender,
            )
            .await
        }
        FsInbound::FileUnsubscribeRequest(req) => {
            handle_file_unsubscribe(req, source_id, state, sender).await
        }
        FsInbound::FileWriteRequest(req) => handle_file_write(req, state, sender).await,
        FsInbound::FileEntryCreateRequest(req) => handle_entry_create(req, state, sender).await,
        FsInbound::FileEntryRenameRequest(req) => handle_entry_rename(req, state, sender).await,
        FsInbound::FileEntryDuplicateRequest(req) => {
            handle_entry_duplicate(req, state, sender).await
        }
        FsInbound::FileEntryDeleteRequest(req) => handle_entry_delete(req, state, sender).await,
        FsInbound::FileDownloadTokenRequest(req) => handle_download_token(req, state, sender).await,
        FsInbound::FileUploadRequest(req) => handle_file_upload_request(req, state, sender),
    }
}

async fn handle_file_explorer(
    req: FileExplorerRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_file_explorer(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileExplorerResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_explorer_request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_explorer_request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_file_explorer(
    req: FileExplorerRequest,
    guard: &DaemonStateGuard,
) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    match req.mode.as_str() {
        "list" => {
            let rel = req.path.as_deref().unwrap_or("");
            let (dir_path, norm_rel) = resolve_relative_inside_cwd(&root, rel, guard, true, false)?;
            let meta = fs::metadata(&dir_path).map_err(FsOpError::from_io)?;
            if !meta.is_dir() {
                return Err(FsOpError::new(
                    "not_a_directory",
                    "Target is not a directory",
                ));
            }
            let rd = fs::read_dir(&dir_path).map_err(FsOpError::from_io)?;
            let mut entries = Vec::new();
            for item in rd.flatten() {
                let child_path = item.path();
                if !guard.is_allowed_inside_root(&root, &child_path, false) {
                    continue;
                }
                if is_symlink_or_reparse(&child_path) {
                    // Skip symlinks that resolve outside root or into secrets (already filtered
                    // above); skip dangling symlinks too.
                    let Ok(target) = fs::read_link(&child_path) else {
                        continue;
                    };
                    let resolved_link = if target.is_absolute() {
                        resolve_best_effort(&target)
                    } else {
                        resolve_best_effort(&dir_path.join(&target))
                    };
                    if !guard.is_allowed_inside_root(&root, &resolved_link, false) {
                        continue;
                    }
                }
                let Ok(child_meta) = fs::metadata(&child_path) else {
                    continue;
                };
                let name = item.file_name().to_string_lossy().into_owned();
                let entry_rel = if norm_rel.is_empty() {
                    name.clone()
                } else {
                    format!("{norm_rel}/{name}")
                };
                let kind = if child_meta.is_dir() {
                    "directory"
                } else {
                    "file"
                };
                entries.push((
                    !child_meta.is_dir(),
                    name.to_ascii_lowercase(),
                    json!({
                        "name": name,
                        "path": entry_rel,
                        "kind": kind,
                        "size": if child_meta.is_dir() { 0 } else { child_meta.len() },
                        "modifiedAt": format_modified_at(&child_meta),
                    }),
                ));
            }
            entries.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let items: Vec<Value> = entries.into_iter().map(|(_, _, v)| v).collect();
            Ok(json!({
                "requestId": req.request_id,
                "mode": "list",
                "cwd": req.cwd,
                "path": norm_rel,
                "entries": items,
            }))
        }
        "file" => {
            let rel = req
                .path
                .as_deref()
                .ok_or_else(|| FsOpError::new("invalid_path", "path is required for file mode"))?;
            let (file_path, norm_rel) =
                resolve_relative_inside_cwd(&root, rel, guard, false, false)?;
            let meta = fs::metadata(&file_path).map_err(FsOpError::from_io)?;
            if !meta.is_file() {
                return Err(FsOpError::new("not_a_file", "Target is not a regular file"));
            }
            let max_bytes = req.max_bytes.unwrap_or(DEFAULT_FILE_READ_MAX_BYTES);
            if meta.len() > max_bytes {
                return Err(FsOpError::new(
                    "file_too_large",
                    format!(
                        "File size {} bytes exceeds maxBytes limit of {} bytes",
                        meta.len(),
                        max_bytes
                    ),
                ));
            }
            let bytes = fs::read(&file_path).map_err(FsOpError::from_io)?;
            let revision = compute_file_revision(&bytes);
            let modified_at = format_modified_at(&meta);
            let is_binary = is_binary_bytes(&bytes);
            let mime_type = guess_mime_type(&file_path, is_binary);

            if req.if_revision.as_deref() == Some(revision.as_str()) {
                return Ok(json!({
                    "requestId": req.request_id,
                    "mode": "file",
                    "cwd": req.cwd,
                    "path": norm_rel,
                    "notModified": true,
                    "revision": revision,
                    "modifiedAt": modified_at,
                    "size": bytes.len(),
                    "mimeType": mime_type,
                    "isBinary": is_binary,
                }));
            }

            if is_binary {
                let accept_binary = req.accept_binary.unwrap_or(false);
                let (content, encoding) = if accept_binary {
                    (Value::String(BASE64_STANDARD.encode(&bytes)), "base64")
                } else {
                    (Value::Null, "binary")
                };
                return Ok(json!({
                    "requestId": req.request_id,
                    "mode": "file",
                    "cwd": req.cwd,
                    "path": norm_rel,
                    "notModified": false,
                    "isBinary": true,
                    "contentEncoding": encoding,
                    "content": content,
                    "revision": revision,
                    "modifiedAt": modified_at,
                    "size": bytes.len(),
                    "mimeType": mime_type,
                }));
            }

            let text = String::from_utf8(bytes)
                .map_err(|_| FsOpError::new("invalid_encoding", "File is not valid UTF-8"))?;
            Ok(json!({
                "requestId": req.request_id,
                "mode": "file",
                "cwd": req.cwd,
                "path": norm_rel,
                "notModified": false,
                "isBinary": false,
                "contentEncoding": "utf-8",
                "content": text,
                "revision": revision,
                "modifiedAt": modified_at,
                "size": text.len(),
                "mimeType": mime_type,
            }))
        }
        other => Err(FsOpError::new(
            "invalid_mode",
            format!("Unsupported file_explorer mode '{other}'"),
        )),
    }
}

async fn handle_file_subscribe(
    req: FileSubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    if ownership == SubscriptionOwnership::Modern
        && (req.subscription_id.is_some() || client_subscription_id.is_some())
    {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some("fs.file.subscribe.request"),
            "invalid_subscription_id",
            "Subscription IDs are assigned by the host in Modern mode",
        );
        return;
    }

    let guard = Arc::clone(&state.file_guard);
    let cwd_cl = req.cwd.clone();
    let path_cl = req.path.clone();
    let validated = tokio::task::spawn_blocking(move || {
        let root = resolve_cwd(&cwd_cl, &guard)?;
        let (_, norm_rel) = resolve_relative_inside_cwd(&root, &path_cl, &guard, false, true)?;
        let version = read_file_version_checked(&root, &norm_rel, &guard)?;
        Ok::<_, FsOpError>((root, norm_rel, version))
    })
    .await;

    let (root, norm_rel, initial_version) = match validated {
        Ok(Ok(val)) => val,
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                err.code,
                &err.message,
            );
            return;
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                "internal_error",
                &join_err.to_string(),
            );
            return;
        }
    };

    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(request_id.clone()), None)
    else {
        return;
    };
    let requested = if ownership == SubscriptionOwnership::Legacy {
        req.subscription_id
            .as_deref()
            .or(client_subscription_id.as_deref())
    } else {
        None
    };

    let fs_subs_for_stop = Arc::clone(&state.fs_subscriptions);
    let observer_for_stop = Arc::clone(&state.file_observer);
    let sub_id_slot = Arc::new(Mutex::new(None::<String>));
    let sub_id_slot_cb = Arc::clone(&sub_id_slot);

    let stop_fn = Arc::new(move || {
        let maybe_id = sub_id_slot_cb
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(sid) = maybe_id
            && let Some(obs_id) = fs_subs_for_stop.detach_sync(&sid)
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let obs = Arc::clone(&observer_for_stop);
            rt.spawn(async move {
                let _ = obs.unsubscribe(&obs_id).await;
            });
        }
    });

    let sub_handle = match state.delivery.begin_subscription(
        &ctx,
        "fs-file",
        requested,
        Some(&format!("fs-file:{}:{}", root.display(), norm_rel)),
        Arc::new(|| true),
        stop_fn,
    ) {
        Ok(h) => h,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.subscribe.request"),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    let sub_id = sub_handle.id().to_owned();
    let response_id = sub_handle.response_id().to_owned();
    *sub_id_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(sub_id.clone());

    if let Err(err) = state
        .fs_subscriptions
        .register(
            root,
            norm_rel.clone(),
            initial_version.clone(),
            sub_handle,
            sender.clone(),
        )
        .await
    {
        state.delivery.release_subscription(source_id, &sub_id);
        send_rpc_error_pub(
            sender,
            &request_id,
            Some("fs.file.subscribe.request"),
            err.code(),
            &err.to_string(),
        );
        return;
    }

    let version_json = match initial_version {
        Some(ver) => json!({
            "revision": ver.revision,
            "modifiedAt": ver.modified_at,
        }),
        None => Value::Null,
    };
    send_session_json_pub(
        sender,
        &FsOutbound::FileSubscribeResponse {
            payload: json!({
                "requestId": request_id,
                "subscriptionId": response_id,
                "path": norm_rel,
                "version": version_json,
            }),
        },
    );
}

async fn handle_file_unsubscribe(
    req: FileUnsubscribeRequest,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    // Capture orphaned observer ID synchronously BEFORE calling release_subscription so this
    // explicit unsubscribe request awaits the FileObserverService barrier before responding.
    let orphaned_obs = state
        .fs_subscriptions
        .find_sub_for_source(source_id, &req.subscription_id)
        .and_then(|sid| state.fs_subscriptions.detach_sync(&sid));
    let released = state
        .delivery
        .release_subscription(source_id, &req.subscription_id);
    if let Some(obs_id) = orphaned_obs {
        state.fs_subscriptions.release_barrier(Some(obs_id)).await;
    }
    send_session_json_pub(
        sender,
        &FsOutbound::FileUnsubscribeResponse {
            payload: json!({
                "requestId": req.request_id,
                "subscriptionId": req.subscription_id,
                "unsubscribed": released,
            }),
        },
    );
}

async fn handle_file_write(
    req: FileWriteRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_file_write(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileWriteResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.write.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.file.write.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_file_write(req: FileWriteRequest, guard: &DaemonStateGuard) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    let (target, norm_rel) = resolve_relative_inside_cwd(&root, &req.path, guard, false, true)?;

    let bytes = match req.content_encoding.as_deref() {
        None | Some("utf-8") | Some("utf8") => req.content.into_bytes(),
        Some("base64") => BASE64_STANDARD
            .decode(req.content.trim())
            .map_err(|err| FsOpError::new("invalid_encoding", format!("Invalid base64: {err}")))?,
        Some(other) => {
            return Err(FsOpError::new(
                "invalid_encoding",
                format!("Unsupported contentEncoding '{other}'"),
            ));
        }
    };

    // Optimistic concurrency check: verify both expectedModifiedAt and expectedRevision.
    match fs::symlink_metadata(&target) {
        Ok(meta) => {
            if is_symlink_or_reparse(&target) {
                return Err(FsOpError::forbidden("Refusing symlink write target"));
            }
            if !meta.is_file() {
                return Err(FsOpError::new("not_a_file", "Target is not a regular file"));
            }
            let current_modified_at = format_modified_at(&meta);
            let current_bytes = fs::read(&target).map_err(FsOpError::from_io)?;
            let current_revision = compute_file_revision(&current_bytes);

            if let Some(expected_rev) = req.expected_revision.as_deref()
                && expected_rev != current_revision
            {
                return Err(FsOpError::new(
                    CODE_STALE_WRITE_CONFLICT,
                    format!(
                        "Stale-write conflict for '{norm_rel}': expected revision {expected_rev}, found {current_revision}"
                    ),
                ));
            }
            if !req.expected_modified_at.trim().is_empty()
                && !modified_at_matches(&current_modified_at, req.expected_modified_at.trim())
            {
                return Err(FsOpError::new(
                    CODE_STALE_WRITE_CONFLICT,
                    format!(
                        "Stale-write conflict for '{norm_rel}': expected modifiedAt {}, found {current_modified_at}",
                        req.expected_modified_at
                    ),
                ));
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !req.expected_modified_at.trim().is_empty() || req.expected_revision.is_some() {
                return Err(FsOpError::new(
                    CODE_STALE_WRITE_CONFLICT,
                    format!("Stale-write conflict for '{norm_rel}': file was deleted externally"),
                ));
            }
            if let Some(parent) = target.parent()
                && !parent.exists()
            {
                return Err(FsOpError::new(
                    "not_found",
                    "Parent directory does not exist",
                ));
            }
        }
        Err(err) => return Err(FsOpError::from_io(err)),
    }

    write_workspace_file_atomic(&target, &bytes)?;

    let new_meta = fs::symlink_metadata(&target).map_err(FsOpError::from_io)?;
    let new_modified_at = format_modified_at(&new_meta);
    let new_revision = compute_file_revision(&bytes);

    Ok(json!({
        "requestId": req.request_id,
        "cwd": req.cwd,
        "path": norm_rel,
        "revision": new_revision,
        "modifiedAt": new_modified_at,
        "size": bytes.len(),
    }))
}

/// Writes workspace file bytes atomically via a same-directory temp file + `sync_all` + rename,
/// rejecting symlink targets while preserving existing POSIX file permissions (never `chmod 0700`
/// user project directories!).
fn write_workspace_file_atomic(target: &Path, data: &[u8]) -> Result<(), FsOpError> {
    if is_symlink_or_reparse(target) {
        return Err(FsOpError::forbidden("Refusing atomic write to symlink"));
    }
    let existing_perms = fs::symlink_metadata(target).ok().map(|m| m.permissions());
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| FsOpError::new("invalid_path", "Target has no parent directory"))?;
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let temp_path = parent.join(format!(
        ".{file_name}.{}.{}.lyrel.tmp",
        std::process::id(),
        Uuid::new_v4()
    ));

    let write_res = (|| -> io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        if let Some(perms) = existing_perms {
            let _ = fs::set_permissions(&temp_path, perms);
        }
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(FsOpError::from_io(err));
    }

    let start = Instant::now();
    loop {
        if is_symlink_or_reparse(target) {
            let _ = fs::remove_file(&temp_path);
            return Err(FsOpError::forbidden("Refusing atomic write to symlink"));
        }
        match fs::rename(&temp_path, target) {
            Ok(()) => return Ok(()),
            Err(err)
                if cfg!(windows)
                    && is_retryable_windows_error(&err)
                    && start.elapsed() < ATOMIC_RETRY_BUDGET =>
            {
                std::thread::sleep(ATOMIC_RETRY_STEP);
            }
            Err(err) => {
                let _ = fs::remove_file(&temp_path);
                return Err(FsOpError::from_io(err));
            }
        }
    }
}

async fn handle_entry_create(
    req: FileEntryCreateRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_create(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryCreateResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.create.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.create.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_entry_create(
    req: FileEntryCreateRequest,
    guard: &DaemonStateGuard,
) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    let (parent_dir, parent_rel) =
        resolve_relative_inside_cwd(&root, &req.parent_path, guard, true, true)?;
    let safe_name = validate_safe_file_name(&req.name).map_err(FsOpError::forbidden)?;
    let target = parent_dir.join(&safe_name);
    if !guard.is_allowed_inside_root(&root, &target, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }
    let entry_rel = if parent_rel.is_empty() {
        safe_name.clone()
    } else {
        format!("{parent_rel}/{safe_name}")
    };

    match req.kind.as_str() {
        "file" => {
            let f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(FsOpError::from_io)?;
            f.sync_all().map_err(FsOpError::from_io)?;
            drop(f);
            let meta = fs::symlink_metadata(&target).map_err(FsOpError::from_io)?;
            Ok(json!({
                "requestId": req.request_id,
                "cwd": req.cwd,
                "path": entry_rel,
                "name": safe_name,
                "kind": "file",
                "size": 0,
                "modifiedAt": format_modified_at(&meta),
                "revision": compute_file_revision(&[]),
            }))
        }
        "directory" => {
            fs::create_dir(&target).map_err(FsOpError::from_io)?;
            let meta = fs::symlink_metadata(&target).map_err(FsOpError::from_io)?;
            Ok(json!({
                "requestId": req.request_id,
                "cwd": req.cwd,
                "path": entry_rel,
                "name": safe_name,
                "kind": "directory",
                "size": 0,
                "modifiedAt": format_modified_at(&meta),
            }))
        }
        other => Err(FsOpError::new(
            "invalid_kind",
            format!("Unsupported entry kind '{other}' (expected 'file' or 'directory')"),
        )),
    }
}

async fn handle_entry_rename(
    req: FileEntryRenameRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_rename(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryRenameResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.rename.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.rename.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_entry_rename(
    req: FileEntryRenameRequest,
    guard: &DaemonStateGuard,
) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    let (src, old_rel) = resolve_relative_inside_cwd(&root, &req.path, guard, false, true)?;
    let safe_name = validate_safe_file_name(&req.name).map_err(FsOpError::forbidden)?;
    let meta = fs::symlink_metadata(&src).map_err(FsOpError::from_io)?;
    let kind = if meta.is_dir() { "directory" } else { "file" };
    let parent = src
        .parent()
        .ok_or_else(|| FsOpError::new("invalid_path", "Cannot rename root directory"))?;
    let dest = parent.join(&safe_name);
    if !guard.is_allowed_inside_root(&root, &dest, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }

    let is_case_only_same = cfg!(any(windows, target_os = "macos"))
        && src
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|old_n| old_n.eq_ignore_ascii_case(&safe_name));
    if !is_case_only_same && dest.exists() {
        return Err(FsOpError::new(
            "already_exists",
            format!("Target '{safe_name}' already exists"),
        ));
    }

    fs::rename(&src, &dest).map_err(FsOpError::from_io)?;
    let new_rel = relative_inside_root(&root, &dest).unwrap_or_else(|| safe_name.clone());
    Ok(json!({
        "requestId": req.request_id,
        "cwd": req.cwd,
        "oldPath": old_rel,
        "path": new_rel,
        "name": safe_name,
        "kind": kind,
    }))
}

async fn handle_entry_duplicate(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_duplicate(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryDuplicateResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.duplicate.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.duplicate.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_entry_duplicate(
    req: FilePathRequest,
    guard: &DaemonStateGuard,
) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    let (src, src_rel) = resolve_relative_inside_cwd(&root, &req.path, guard, false, true)?;
    let meta = fs::symlink_metadata(&src).map_err(FsOpError::from_io)?;
    let parent = src
        .parent()
        .ok_or_else(|| FsOpError::new("invalid_path", "Cannot duplicate root directory"))?;
    let src_name = src
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| FsOpError::new("invalid_path", "Invalid source filename"))?;
    let (copy_name, dest) = pick_duplicate_name(parent, src_name, meta.is_dir())?;
    if !guard.is_allowed_inside_root(&root, &dest, false) {
        return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
    }

    let kind = if meta.is_dir() {
        copy_dir_no_symlinks(&root, &src, &dest, guard)?;
        "directory"
    } else {
        fs::copy(&src, &dest).map_err(FsOpError::from_io)?;
        "file"
    };
    let dest_rel = relative_inside_root(&root, &dest).unwrap_or_else(|| copy_name.clone());
    Ok(json!({
        "requestId": req.request_id,
        "cwd": req.cwd,
        "sourcePath": src_rel,
        "path": dest_rel,
        "name": copy_name,
        "kind": kind,
    }))
}

fn pick_duplicate_name(
    parent: &Path,
    src_name: &str,
    is_dir: bool,
) -> Result<(String, PathBuf), FsOpError> {
    let (stem, ext) = if is_dir {
        (src_name, "")
    } else if let Some(dot) = src_name.rfind('.')
        && dot > 0
    {
        (&src_name[..dot], &src_name[dot..])
    } else {
        (src_name, "")
    };

    for idx in 1..=MAX_DUPLICATE_ATTEMPTS {
        let suffix = if idx == 1 {
            " copy".to_owned()
        } else {
            format!(" copy {idx}")
        };
        let max_stem_bytes = MAX_FILE_NAME_BYTES.saturating_sub(suffix.len() + ext.len());
        let mut trimmed_stem = stem;
        while trimmed_stem.len() > max_stem_bytes {
            let Some(last_char_idx) = trimmed_stem.char_indices().last().map(|(i, _)| i) else {
                break;
            };
            trimmed_stem = &trimmed_stem[..last_char_idx];
        }
        let candidate_name = format!("{trimmed_stem}{suffix}{ext}");
        let Ok(safe_name) = validate_safe_file_name(&candidate_name) else {
            continue;
        };
        let candidate_path = parent.join(&safe_name);
        if !candidate_path.exists() {
            return Ok((safe_name, candidate_path));
        }
    }
    Err(FsOpError::new(
        "already_exists",
        "Could not generate unique duplicate filename",
    ))
}

fn copy_dir_no_symlinks(
    root: &Path,
    src: &Path,
    dest: &Path,
    guard: &DaemonStateGuard,
) -> Result<(), FsOpError> {
    fs::create_dir(dest).map_err(FsOpError::from_io)?;
    let rd = fs::read_dir(src).map_err(FsOpError::from_io)?;
    for entry in rd {
        let entry = entry.map_err(FsOpError::from_io)?;
        let child_src = entry.path();
        if is_symlink_or_reparse(&child_src) {
            return Err(FsOpError::forbidden(
                "Refusing to duplicate symlink inside directory",
            ));
        }
        if !guard.is_allowed_inside_root(root, &child_src, false) {
            return Err(FsOpError::forbidden(DAEMON_STATE_ACCESS_MESSAGE));
        }
        let child_dest = dest.join(entry.file_name());
        let ft = entry.file_type().map_err(FsOpError::from_io)?;
        if ft.is_dir() {
            copy_dir_no_symlinks(root, &child_src, &child_dest, guard)?;
        } else if ft.is_file() {
            let _ = File::open(&child_src).map_err(FsOpError::from_io)?;
            fs::copy(&child_src, &child_dest).map_err(FsOpError::from_io)?;
        }
    }
    Ok(())
}

async fn handle_entry_delete(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let result = tokio::task::spawn_blocking(move || execute_entry_delete(req, &guard)).await;
    match result {
        Ok(Ok(payload)) => {
            send_session_json_pub(sender, &FsOutbound::FileEntryDeleteResponse { payload });
        }
        Ok(Err(err)) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.delete.request"),
                err.code,
                &err.message,
            );
        }
        Err(join_err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("fs.entry.delete.request"),
                "internal_error",
                &join_err.to_string(),
            );
        }
    }
}

fn execute_entry_delete(
    req: FilePathRequest,
    guard: &DaemonStateGuard,
) -> Result<Value, FsOpError> {
    let root = resolve_cwd(&req.cwd, guard)?;
    let (target, norm_rel) = resolve_relative_inside_cwd(&root, &req.path, guard, false, true)?;
    let meta = fs::symlink_metadata(&target).map_err(FsOpError::from_io)?;
    if meta.is_dir() {
        fs::remove_dir_all(&target).map_err(FsOpError::from_io)?;
    } else {
        fs::remove_file(&target).map_err(FsOpError::from_io)?;
    }
    Ok(json!({
        "requestId": req.request_id,
        "cwd": req.cwd,
        "path": norm_rel,
        "deleted": true,
    }))
}

async fn handle_download_token(
    req: FilePathRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let request_id = req.request_id.clone();
    let guard = Arc::clone(&state.file_guard);
    let store = Arc::clone(&state.file_transfer);
    let result = tokio::task::spawn_blocking(move || {
        let p = Path::new(&req.path);
        let target = if p.is_absolute() {
            if guard.is_path_refused(p, false) || is_symlink_or_reparse(p) {
                return Err(FileTransferError::Forbidden {
                    code: CODE_PATH_FORBIDDEN,
                    message: DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
                });
            }
            resolve_best_effort(p)
        } else {
            let root = resolve_cwd(&req.cwd, &guard).map_err(|e| FileTransferError::Forbidden {
                code: e.code,
                message: e.message,
            })?;
            let (resolved, _) = resolve_relative_inside_cwd(&root, &req.path, &guard, false, true)
                .map_err(|e| FileTransferError::Forbidden {
                    code: e.code,
                    message: e.message,
                })?;
            resolved
        };
        store.issue_download_token(&target)
    })
    .await;

    match result {
        Ok(Ok(token)) => send_session_json_pub(
            sender,
            &FsOutbound::FileDownloadTokenResponse {
                payload: json!({
                    "requestId": request_id,
                    "token": token,
                    "url": format!("/api/files/download?token={token}"),
                }),
            },
        ),
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some("file_download_token_request"),
                code,
                &message,
            );
        }
        Ok(Err(err)) => send_rpc_error_pub(
            sender,
            &request_id,
            Some("file_download_token_request"),
            "download_token_failed",
            &err.to_string(),
        ),
        Err(join_err) => send_rpc_error_pub(
            sender,
            &request_id,
            Some("file_download_token_request"),
            "internal_error",
            &join_err.to_string(),
        ),
    }
}

fn handle_file_upload_request(
    req: FileUploadRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    if let Err(msg) = validate_safe_file_name(&req.file_name) {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            CODE_PATH_FORBIDDEN,
            msg,
        );
        return;
    }
    if req.mime_type.trim().is_empty() {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            "invalid_file_transfer",
            "mimeType must be non-empty",
        );
        return;
    }
    let max_bytes = state.file_transfer.max_bytes_for_mime(&req.mime_type);
    if req.size > max_bytes as u64 {
        send_rpc_error_pub(
            sender,
            &req.request_id,
            Some("file.upload.request"),
            "file_too_large",
            &format!("Uploaded file exceeds maximum allowed size of {max_bytes} bytes"),
        );
        return;
    }
    send_session_json_pub(
        sender,
        &FsOutbound::FileUploadResponse {
            payload: json!({
                "requestId": req.request_id,
                "ready": true,
                "transport": "binary",
                "chunkBytes": crate::file_transfer::TRANSFER_CHUNK_BYTES,
            }),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn resolve_cwd_strips_windows_verbatim_and_enforces_traversal_guard() {
        let home = TempDir::new().unwrap();
        let ws = TempDir::new().unwrap();
        let guard = DaemonStateGuard::new(home.path().to_path_buf());

        let resolved = resolve_cwd(&ws.path().to_string_lossy(), &guard).unwrap();
        assert!(resolved.is_dir());
        #[cfg(windows)]
        {
            let text = resolved.to_string_lossy();
            assert!(
                !text.starts_with(r"\\?\"),
                "expected verbatim prefix stripped, got {text}"
            );
            let verbatim = format!(r"\\?\{}", resolved.display());
            let from_verbatim = resolve_cwd(&verbatim, &guard).unwrap();
            assert_eq!(from_verbatim, resolved);
        }

        let trav = format!("{}{}..{}outside", ws.path().display(), std::path::MAIN_SEPARATOR, std::path::MAIN_SEPARATOR);
        let err = resolve_cwd(&trav, &guard).unwrap_err();
        assert_eq!(err.code, CODE_PATH_FORBIDDEN);

        let home_err = resolve_cwd(&home.path().to_string_lossy(), &guard).unwrap_err();
        assert_eq!(home_err.code, CODE_PATH_FORBIDDEN);
    }

    #[test]
    fn resolve_relative_normalizes_dot_slash_and_rejects_traversal_or_backslash() {
        let home = TempDir::new().unwrap();
        let ws = TempDir::new().unwrap();
        fs::create_dir_all(ws.path().join("src")).unwrap();
        fs::write(ws.path().join("src/app.ts"), "export const a = 1;\n").unwrap();
        let guard = DaemonStateGuard::new(home.path().to_path_buf());
        let root = resolve_cwd(&ws.path().to_string_lossy(), &guard).unwrap();

        let (_, norm) =
            resolve_relative_inside_cwd(&root, "./src/./app.ts", &guard, false, true).unwrap();
        assert_eq!(norm, "src/app.ts");

        for bad in [
            "../secret.txt",
            "src\\app.ts",
            "src/../../etc/passwd",
            "bad\0.txt",
            "client-keypair.json",
            "C:/Windows/System32",
        ] {
            let err = resolve_relative_inside_cwd(&root, bad, &guard, false, true).unwrap_err();
            assert_eq!(err.code, CODE_PATH_FORBIDDEN, "expected forbidden for {bad}");
        }
    }

    #[test]
    fn explorer_read_and_write_preserve_crlf_and_detect_stale_revision() {
        let home = TempDir::new().unwrap();
        let ws = TempDir::new().unwrap();
        let file = ws.path().join("win.ts");
        fs::write(&file, "const a = 1;\r\nconst b = 2;\r\n").unwrap();
        let guard = DaemonStateGuard::new(home.path().to_path_buf());
        let cwd = ws.path().to_string_lossy().into_owned();

        let read_val = execute_file_explorer(
            FileExplorerRequest {
                request_id: "r1".to_owned(),
                cwd: cwd.clone(),
                path: Some("win.ts".to_owned()),
                mode: "file".to_owned(),
                accept_binary: Some(false),
                max_bytes: None,
                if_revision: None,
            },
            &guard,
        )
        .unwrap();
        assert_eq!(read_val["content"], "const a = 1;\r\nconst b = 2;\r\n");
        let rev = read_val["revision"].as_str().unwrap().to_owned();
        let modified_at = read_val["modifiedAt"].as_str().unwrap().to_owned();

        let write_val = execute_file_write(
            FileWriteRequest {
                request_id: "w1".to_owned(),
                cwd: cwd.clone(),
                path: "win.ts".to_owned(),
                content: "const a = 1;\r\nconst b = 3;\r\n".to_owned(),
                content_encoding: Some("utf-8".to_owned()),
                expected_modified_at: modified_at.clone(),
                expected_revision: Some(rev.clone()),
            },
            &guard,
        )
        .unwrap();
        assert_ne!(write_val["revision"], rev);
        assert_eq!(
            fs::read(&file).unwrap(),
            b"const a = 1;\r\nconst b = 3;\r\n"
        );

        let stale_err = execute_file_write(
            FileWriteRequest {
                request_id: "w2".to_owned(),
                cwd,
                path: "win.ts".to_owned(),
                content: "overwrite".to_owned(),
                content_encoding: Some("utf-8".to_owned()),
                expected_modified_at: modified_at,
                expected_revision: Some(rev),
            },
            &guard,
        )
        .unwrap_err();
        assert_eq!(stale_err.code, CODE_STALE_WRITE_CONFLICT);
    }
}
