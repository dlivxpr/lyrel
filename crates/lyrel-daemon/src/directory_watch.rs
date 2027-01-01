//! Real-time `lyrel.fs.directory.*` directory watch service reusing [`FileObserverService`]
//! and [`SessionDelivery`] with debounced POSIX-normalized relative path batching and ignore
//! filtering (`.git/objects`, `node_modules`, `target`, `.nsh`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::compat::validate_lyrel_extension_tag;
use lyrel_protocol::session::directory_watch::{
    DirectorySubscribeRequest, DirectorySubscribeResponsePayload, DirectoryUnsubscribeRequest,
    DirectoryUnsubscribeResponsePayload, DirectoryUpdatePayload, DirectoryWatchInbound,
    DirectoryWatchOutbound, decode_inbound,
};
use serde_json::Value;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::authorization::{AuthorizationService, SessionAuthorization};
use crate::file_guard::{
    CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard, is_symlink_or_reparse,
    resolve_best_effort,
};
use crate::file_observer::{
    DEFAULT_IGNORED_DIR_NAMES, FileObservationPrecision, FileObserverError, FileObserverEvent,
    FileObserverService, IgnoreRules, SubscribeOptions, SubscriptionId as ObserverSubscriptionId,
};
use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::{OwnedSubscriptionHandle, SourceId};
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Default debounce window coalescing rapid directory changes into one `lyrel.fs.directory.update`.
pub const DEFAULT_DIRECTORY_WATCH_DEBOUNCE: Duration = Duration::from_millis(60);

const IGNORED_DIRECTORY_SEGMENTS: &[&str] = &["node_modules", "target", ".nsh"];

struct ActiveDirSub {
    root: PathBuf,
    raw_cwd: String,
    sub_rel_path: String,
    handle: OwnedSubscriptionHandle,
    sender: OutboundSender,
    active: AtomicBool,
    pending_paths: Mutex<BTreeSet<String>>,
    debounce_scheduled: AtomicBool,
    cancel: CancellationToken,
    flush_notify: Notify,
}

struct RootWatchState {
    observer_id: ObserverSubscriptionId,
    subscribers: HashSet<String>,
}

#[derive(Default)]
struct DirWatchRegistryInner {
    by_sub_id: HashMap<String, Arc<ActiveDirSub>>,
    roots: HashMap<PathBuf, RootWatchState>,
}

/// Manages real-time `lyrel.fs.directory.*` subscriptions multiplexed onto [`FileObserverService`].
pub struct DirectoryWatchManager {
    observer: Arc<FileObserverService>,
    guard: Arc<DaemonStateGuard>,
    debounce: Duration,
    inner: Arc<Mutex<DirWatchRegistryInner>>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

impl DirectoryWatchManager {
    /// Creates a new manager backed by `observer` and `guard`.
    pub fn new(observer: Arc<FileObserverService>, guard: Arc<DaemonStateGuard>) -> Self {
        Self {
            observer,
            guard,
            debounce: DEFAULT_DIRECTORY_WATCH_DEBOUNCE,
            inner: Arc::new(Mutex::new(DirWatchRegistryInner::default())),
            lifecycle_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Overrides the debounce batching window (useful in deterministic tests).
    pub fn with_debounce(mut self, debounce: Duration) -> Self {
        self.debounce = debounce;
        self
    }

    /// Number of active directory subscriptions across all connected sessions.
    pub fn active_subscription_count(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_sub_id
            .len()
    }

    /// Subscribes to directory changes under `root` / `sub_rel_path`, reusing an active
    /// [`FileObserverService`] root watch whenever multiple clients watch the same root.
    pub async fn register(
        self: &Arc<Self>,
        root: PathBuf,
        raw_cwd: String,
        sub_rel_path: String,
        handle: OwnedSubscriptionHandle,
        sender: OutboundSender,
    ) -> Result<(), FileObserverError> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let sub_id = handle.id().to_owned();
        let active_sub = Arc::new(ActiveDirSub {
            root: root.clone(),
            raw_cwd,
            sub_rel_path,
            handle,
            sender,
            active: AtomicBool::new(true),
            pending_paths: Mutex::new(BTreeSet::new()),
            debounce_scheduled: AtomicBool::new(false),
            cancel: CancellationToken::new(),
            flush_notify: Notify::new(),
        });

        let has_root_watch = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.roots.contains_key(&root)
        };

        if !has_root_watch {
            let inner_weak = Arc::downgrade(&self.inner);
            let debounce = self.debounce;
            let cb = Arc::new(move |ev: FileObserverEvent| {
                let Some(inner_arc) = inner_weak.upgrade() else {
                    return;
                };
                on_directory_observer_event(ev, inner_arc, debounce);
            });
            let mut opts = SubscribeOptions::new(root.clone());
            opts.precision = FileObservationPrecision::Changes;
            opts.ignore = default_directory_watch_ignore();
            opts.cancel = CancellationToken::new();
            opts.max_attempts = Some(1);
            let observer_id = self.observer.subscribe(opts, cb).await?;
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.roots.insert(
                root.clone(),
                RootWatchState {
                    observer_id,
                    subscribers: HashSet::new(),
                },
            );
        }

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.by_sub_id.insert(sub_id.clone(), active_sub);
        if let Some(rw) = guard.roots.get_mut(&root) {
            rw.subscribers.insert(sub_id);
        }
        Ok(())
    }

    /// Synchronously detaches a subscription (invoked by `SessionDelivery` stop hook).
    pub fn detach_sync(&self, sub_id: &str) -> Option<ObserverSubscriptionId> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sub = guard.by_sub_id.remove(sub_id)?;
        sub.active.store(false, Ordering::Release);
        sub.cancel.cancel();
        sub.flush_notify.notify_waiters();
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

    /// Awaits teardown of an orphaned [`FileObserverService`] watcher.
    pub async fn release_barrier(&self, root_hint: Option<ObserverSubscriptionId>) {
        if let Some(obs_id) = root_hint {
            let _lifecycle = self.lifecycle_lock.lock().await;
            let _ = self.observer.unsubscribe(&obs_id).await;
        }
    }

    /// Detaches and awaits teardown of all directory watches rooted at or inside `cwd`.
    ///
    /// Ensures Windows `ReadDirectoryChangesW` handles are closed before removing a worktree.
    pub async fn detach_cwd(&self, cwd: &Path) {
        let resolved = fs::canonicalize(cwd)
            .map(|p| resolve_best_effort(&p))
            .unwrap_or_else(|_| resolve_best_effort(cwd));
        let target_key = crate::git_root_watcher::lexical_project_root_key(&resolved);
        let raw_key = crate::git_root_watcher::lexical_project_root_key(cwd);
        let matches_target = |root: &Path| {
            let root_key = crate::git_root_watcher::lexical_project_root_key(root);
            [&target_key, &raw_key].into_iter().any(|tk| {
                !tk.is_empty()
                    && (root_key == *tk || root_key.starts_with(&format!("{tk}/")))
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
                            sub.cancel.cancel();
                            sub.flush_notify.notify_waiters();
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

    /// Looks up the server-assigned subscription ID for an active subscription matching
    /// `id_or_response_id` on `source_id`.
    pub fn find_sub_for_source(
        &self,
        source_id: SourceId,
        id_or_response_id: &str,
    ) -> Option<String> {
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

/// Returns ignore rules pruning `.git/objects`, `node_modules`, `target`, `.nsh`, and
/// standard heavy directories.
pub fn default_directory_watch_ignore() -> IgnoreRules {
    let mut ignored_dir_names: Vec<String> = DEFAULT_IGNORED_DIR_NAMES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    for extra in [".nsh", "node_modules", "target"] {
        if !ignored_dir_names.iter().any(|d| d == extra) {
            ignored_dir_names.push(extra.to_owned());
        }
    }
    IgnoreRules {
        ignored_dir_names,
        ignored_patterns: vec![
            ".git/objects/**".to_owned(),
            ".git/objects".to_owned(),
            "node_modules/**".to_owned(),
            "target/**".to_owned(),
            ".nsh/**".to_owned(),
        ],
    }
}

/// Normalizes a repo-relative path to POSIX forward slashes, stripping leading `./` and
/// trailing `/`, and rejecting `..`, drive prefixes, UNC paths, NUL bytes, or secret paths.
pub fn normalize_watch_relative_path(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.contains('\0') {
        return Err("path must not contain NUL bytes");
    }
    let slashed = trimmed.replace('\\', "/");
    if slashed.starts_with("//") || slashed.starts_with('/') {
        return Err("path must be relative to cwd");
    }
    // Reject Windows drive prefixes such as `C:` or `c:/foo`.
    if slashed.len() >= 2 && slashed.as_bytes()[0].is_ascii_alphabetic() && slashed.as_bytes()[1] == b':' {
        return Err("path must not contain a drive prefix");
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in slashed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("path traversal '..' is forbidden");
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

/// Returns `true` if a normalized POSIX relative path belongs to `.git/objects`,
/// `node_modules`, `target`, or `.nsh`.
pub fn is_ignored_watch_path(rel_path: &str) -> bool {
    let norm = rel_path.trim_matches('/');
    if norm.is_empty() {
        return false;
    }
    if norm == ".git/objects" || norm.starts_with(".git/objects/") {
        return true;
    }
    for seg in norm.split('/') {
        if IGNORED_DIRECTORY_SEGMENTS.contains(&seg) {
            return true;
        }
    }
    false
}

fn path_matches_scope(sub_scope: &str, changed_rel: &str, is_dir: bool) -> bool {
    if sub_scope.is_empty() {
        return true;
    }
    if paths_eq_rel(sub_scope, changed_rel) {
        return true;
    }
    if is_ancestor_rel(sub_scope, changed_rel) {
        return true;
    }
    // If a parent directory of `sub_scope` was renamed/removed, notify the child watch too.
    is_dir && is_ancestor_rel(changed_rel, sub_scope)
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

fn on_directory_observer_event(
    event: FileObserverEvent,
    inner: Arc<Mutex<DirWatchRegistryInner>>,
    debounce: Duration,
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

    let Ok(norm_path) = normalize_watch_relative_path(&path) else {
        return;
    };
    let norm_old = old_path
        .as_deref()
        .and_then(|p| normalize_watch_relative_path(p).ok());

    let mut candidates = Vec::new();
    if !norm_path.is_empty() && !is_ignored_watch_path(&norm_path) {
        candidates.push(norm_path);
    }
    if let Some(old) = norm_old
        && !old.is_empty()
        && !is_ignored_watch_path(&old)
    {
        candidates.push(old);
    }
    if candidates.is_empty() {
        return;
    }

    let subs: Vec<Arc<ActiveDirSub>> = {
        let reg = inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(rw) = reg.roots.get(&root) else {
            return;
        };
        rw.subscribers
            .iter()
            .filter_map(|sid| reg.by_sub_id.get(sid).cloned())
            .filter(|sub| sub.active.load(Ordering::Acquire))
            .collect()
    };

    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        return;
    };

    for sub in subs {
        let matched: Vec<String> = candidates
            .iter()
            .filter(|p| path_matches_scope(&sub.sub_rel_path, p, is_dir))
            .cloned()
            .collect();
        if matched.is_empty() {
            continue;
        }
        {
            let mut pending = sub.pending_paths.lock().unwrap_or_else(|e| e.into_inner());
            for p in matched {
                pending.insert(p);
            }
        }
        if !sub.debounce_scheduled.swap(true, Ordering::AcqRel) {
            let sub_cl = Arc::clone(&sub);
            rt.spawn(async move {
                tokio::select! {
                    _ = sub_cl.cancel.cancelled() => {
                        sub_cl.debounce_scheduled.store(false, Ordering::Release);
                        return;
                    }
                    _ = sub_cl.handle.token().cancelled() => {
                        sub_cl.debounce_scheduled.store(false, Ordering::Release);
                        return;
                    }
                    _ = tokio::time::sleep(debounce) => {}
                }
                sub_cl.debounce_scheduled.store(false, Ordering::Release);
                if !sub_cl.active.load(Ordering::Acquire)
                    || sub_cl.handle.delivery_proof().is_none()
                {
                    return;
                }
                let changed_paths: Vec<String> = {
                    let mut pending = sub_cl
                        .pending_paths
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *pending).into_iter().collect()
                };
                if changed_paths.is_empty() {
                    return;
                }
                send_session_json_pub(
                    &sub_cl.sender,
                    &DirectoryWatchOutbound::Update {
                        payload: DirectoryUpdatePayload {
                            subscription_id: sub_cl.handle.response_id().to_owned(),
                            cwd: sub_cl.raw_cwd.clone(),
                            path: sub_cl.sub_rel_path.clone(),
                            changed_paths,
                        },
                    },
                );
            });
        }
    }
}

fn resolve_watch_root_and_rel(
    raw_cwd: &str,
    raw_rel: &str,
    guard: &DaemonStateGuard,
) -> Result<(PathBuf, String), (&'static str, String)> {
    if raw_cwd.trim().is_empty() || raw_cwd.contains('\0') {
        return Err(("invalid_path", "cwd must be non-empty".to_owned()));
    }
    let cwd_raw = Path::new(raw_cwd);
    if cwd_raw.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err((CODE_PATH_FORBIDDEN, "cwd must not contain '..'".to_owned()));
    }
    if guard.is_path_refused(cwd_raw, false) {
        return Err((CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE.to_owned()));
    }
    let canon = fs::canonicalize(cwd_raw).map_err(|err| ("not_found", err.to_string()))?;
    let root = resolve_best_effort(&canon);
    if !root.is_dir() {
        return Err(("not_a_directory", "cwd is not a directory".to_owned()));
    }
    if guard.is_path_refused(&root, false) {
        return Err((CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE.to_owned()));
    }

    let norm_rel = normalize_watch_relative_path(raw_rel)
        .map_err(|msg| (CODE_PATH_FORBIDDEN, msg.to_owned()))?;
    if !norm_rel.is_empty() {
        let mut cur = root.clone();
        for seg in norm_rel.split('/') {
            cur.push(seg);
            if guard.is_path_refused(&cur, false) {
                return Err((CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE.to_owned()));
            }
            if is_symlink_or_reparse(&cur)
                && let Ok(target) = fs::read_link(&cur)
            {
                let resolved_link = if target.is_absolute() {
                    resolve_best_effort(&target)
                } else {
                    let parent = cur.parent().unwrap_or(&root);
                    resolve_best_effort(&parent.join(&target))
                };
                if !guard.is_allowed_inside_root(&root, &resolved_link, false) {
                    return Err((CODE_PATH_FORBIDDEN, "Refusing symlink escape".to_owned()));
                }
            }
        }
        if !guard.is_allowed_inside_root(&root, &cur, false) {
            return Err((CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE.to_owned()));
        }
    }
    Ok((root, norm_rel))
}

/// Dispatches `lyrel.fs.directory.*` extension Session RPCs before standard protocol decoding.
#[allow(clippy::too_many_arguments)]
pub fn try_handle_lyrel_directory_watch_extension(
    raw_json: &Value,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<&str>,
    authz: &SessionAuthorization,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) -> bool {
    let Some(tag) = raw_json.get("type").and_then(Value::as_str) else {
        return false;
    };
    if !tag.starts_with("lyrel.fs.directory.") {
        return false;
    }
    let request_id = raw_json
        .get("requestId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if let Err(err) = validate_lyrel_extension_tag(tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), "invalid_message", err);
        return true;
    }
    if let Err(err) = AuthorizationService::new().check_lyrel_directory_watch_extension(authz, tag) {
        send_rpc_error_pub(sender, &request_id, Some(tag), err.code, &err.to_string());
        return true;
    }

    let raw_str = raw_json.to_string();
    let msg = match decode_inbound(tag, &raw_str) {
        Ok(Some(m)) => m,
        Ok(None) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "not_implemented",
                "Unknown directory watch extension tag",
            );
            return true;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(tag),
                "invalid_message",
                &err.to_string(),
            );
            return true;
        }
    };

    let state = Arc::clone(state);
    let sender = sender.clone();
    let client_sub_owned = client_subscription_id.map(ToOwned::to_owned);
    tokio::spawn(async move {
        match msg {
            DirectoryWatchInbound::SubscribeRequest(req) => {
                handle_subscribe(req, source_id, ownership, client_sub_owned, &state, &sender).await;
            }
            DirectoryWatchInbound::UnsubscribeRequest(req) => {
                handle_unsubscribe(req, source_id, &state, &sender).await;
            }
        }
    });
    true
}

async fn handle_subscribe(
    req: DirectorySubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let effective_client_sub_id = client_subscription_id.or(req.subscription_id.clone());
    if ownership == SubscriptionOwnership::Modern && effective_client_sub_id.is_some() {
        send_rpc_error_pub(
            sender,
            &req_id,
            Some("lyrel.fs.directory.subscribe.request"),
            "invalid_subscription_id",
            "Subscription IDs are assigned by the host in Modern mode",
        );
        return;
    }

    let cwd_for_task = req.cwd.clone();
    let path_for_task = req.path.clone();
    let guard = Arc::clone(&state.directory_watch.guard);
    let resolved = tokio::task::spawn_blocking(move || {
        resolve_watch_root_and_rel(&cwd_for_task, &path_for_task, &guard)
    })
    .await;

    let (root, norm_rel) = match resolved {
        Ok(Ok(pair)) => pair,
        Ok(Err((code, msg))) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                code,
                &msg,
            );
            return;
        }
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                "internal_error",
                &err.to_string(),
            );
            return;
        }
    };

    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(req_id.clone()), None)
    else {
        return;
    };
    let requested = if ownership == SubscriptionOwnership::Legacy {
        effective_client_sub_id.as_deref()
    } else {
        None
    };

    let mgr_for_stop = Arc::clone(&state.directory_watch);
    let sub_id_cell = Arc::new(Mutex::new(None::<String>));
    let sub_id_for_stop = Arc::clone(&sub_id_cell);
    let legacy_slot = format!("dir:{}:{}", root.display(), norm_rel);
    let handle = match state.delivery.begin_subscription(
        &ctx,
        "directory-watch",
        requested,
        Some(&legacy_slot),
        Arc::new(|| true),
        Arc::new(move || {
            let sid = sub_id_for_stop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(id) = sid {
                let orphaned = mgr_for_stop.detach_sync(&id);
                if let Some(obs_id) = orphaned
                    && let Ok(rt) = tokio::runtime::Handle::try_current()
                {
                    let mgr_cl = Arc::clone(&mgr_for_stop);
                    rt.spawn(async move {
                        mgr_cl.release_barrier(Some(obs_id)).await;
                    });
                }
            }
        }),
    ) {
        Ok(h) => h,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("lyrel.fs.directory.subscribe.request"),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    *sub_id_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle.id().to_owned());

    if let Err(err) = state
        .directory_watch
        .register(
            root,
            req.cwd.clone(),
            norm_rel.clone(),
            handle.clone(),
            sender.clone(),
        )
        .await
    {
        state.delivery.release_subscription(source_id, handle.id());
        send_rpc_error_pub(
            sender,
            &req_id,
            Some("lyrel.fs.directory.subscribe.request"),
            err.code(),
            &err.to_string(),
        );
        return;
    }

    send_session_json_pub(
        sender,
        &DirectoryWatchOutbound::SubscribeResponse {
            payload: DirectorySubscribeResponsePayload {
                request_id: req_id,
                subscription_id: handle.response_id().to_owned(),
                cwd: req.cwd,
                path: norm_rel,
            },
        },
    );
}

async fn handle_unsubscribe(
    req: DirectoryUnsubscribeRequest,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let target_id = state
        .directory_watch
        .find_sub_for_source(source_id, &req.subscription_id)
        .unwrap_or_else(|| req.subscription_id.clone());
    let orphaned = state.directory_watch.detach_sync(&target_id);
    let released = state.delivery.release_subscription(source_id, &target_id);
    state.directory_watch.release_barrier(orphaned).await;

    if let Some(req_id) = req.request_id {
        send_session_json_pub(
            sender,
            &DirectoryWatchOutbound::UnsubscribeResponse {
                payload: DirectoryUnsubscribeResponsePayload {
                    request_id: req_id,
                    subscription_id: req.subscription_id,
                    unsubscribed: released || orphaned.is_some(),
                },
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_observer::FileObserverConfig;
    use crate::owned_subscriptions::SessionDelivery;
    use crate::ws_transport::OutboundSendError;
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    #[test]
    fn normalizes_paths_and_rejects_traversal_and_ignores_heavy_dirs() {
        assert_eq!(normalize_watch_relative_path("").unwrap(), "");
        assert_eq!(normalize_watch_relative_path("./src/ui/").unwrap(), "src/ui");
        assert_eq!(normalize_watch_relative_path(r".\src\ui\").unwrap(), "src/ui");
        assert!(normalize_watch_relative_path("../secret").is_err());
        assert!(normalize_watch_relative_path("src/../secret").is_err());
        assert!(normalize_watch_relative_path("C:\\repo").is_err());
        assert!(normalize_watch_relative_path("//server/share").is_err());

        assert!(is_ignored_watch_path(".git/objects"));
        assert!(is_ignored_watch_path(".git/objects/ab/cdef"));
        assert!(is_ignored_watch_path("node_modules/pkg/index.js"));
        assert!(is_ignored_watch_path("target/debug/lyrel.exe"));
        assert!(is_ignored_watch_path(".nsh/types/lyrel-native.d.ts"));
        assert!(!is_ignored_watch_path("src/components/App.tsx"));
    }

    #[tokio::test]
    async fn directory_watch_emits_debounced_updates_and_filters_ignored_dirs() {
        let dir = TempDir::new().unwrap();
        let root = resolve_best_effort(&fs::canonicalize(dir.path()).unwrap());
        let src_dir = root.join("src");
        let nm_dir = root.join("node_modules").join("dep");
        let git_obj_dir = root.join(".git").join("objects").join("aa");
        let nsh_dir = root.join(".nsh");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&nm_dir).unwrap();
        fs::create_dir_all(&git_obj_dir).unwrap();
        fs::create_dir_all(&nsh_dir).unwrap();

        let lyrel_home = TempDir::new().unwrap();
        let guard = Arc::new(DaemonStateGuard::new(lyrel_home.path().to_path_buf()));
        let observer = Arc::new(FileObserverService::new(FileObserverConfig::default()));
        let manager = Arc::new(
            DirectoryWatchManager::new(Arc::clone(&observer), Arc::clone(&guard))
                .with_debounce(Duration::from_millis(40)),
        );
        let delivery = Arc::new(SessionDelivery::new());
        let source_id = SourceId::new(1);
        delivery
            .attach(source_id, SubscriptionOwnership::Modern)
            .unwrap();
        let ctx = delivery
            .request_context(source_id, Some("req_dw_1".to_owned()), None)
            .unwrap();

        let (tx, mut rx) = mpsc::unbounded_channel();
        let hard_close = CancellationToken::new();
        let sender = OutboundSender::new(tx, 4 * 1024 * 1024, hard_close);

        let handle = delivery
            .begin_subscription(
                &ctx,
                "directory-watch",
                None,
                None,
                Arc::new(|| true),
                Arc::new(|| {}),
            )
            .unwrap();

        manager
            .register(
                root.clone(),
                root.to_string_lossy().into_owned(),
                "src".to_owned(),
                handle.clone(),
                sender,
            )
            .await
            .unwrap();
        assert_eq!(manager.active_subscription_count(), 1);

        // Wait briefly for OS watcher handle readiness before writing test files.
        tokio::time::sleep(Duration::from_millis(120)).await;

        // Ignored writes must NOT emit events.
        fs::write(nm_dir.join("ignored.js"), "ignored").unwrap();
        fs::write(git_obj_dir.join("deadbeef"), "ignored").unwrap();
        fs::write(nsh_dir.join("gen.d.ts"), "ignored").unwrap();

        // Watched subtree create, rename, and delete.
        let file_a = src_dir.join("hello.ts");
        let file_b = src_dir.join("renamed.ts");
        fs::write(&file_a, "export const a = 1;").unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        fs::rename(&file_a, &file_b).unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        fs::remove_file(&file_b).unwrap();

        let mut collected = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some((msg, _))) =
                tokio::time::timeout(Duration::from_millis(250), rx.recv()).await
                && let axum::extract::ws::Message::Text(txt) = msg
            {
                let v: Value = serde_json::from_str(&txt).unwrap();
                let payload = &v["message"]["payload"];
                if let Some(arr) = payload["changedPaths"].as_array() {
                    for p in arr {
                        if let Some(s) = p.as_str() {
                            collected.push(s.to_owned());
                        }
                    }
                }
                if collected.iter().any(|p| p == "src/hello.ts" || p == "src/renamed.ts") {
                    break;
                }
            }
        }

        assert!(
            collected.iter().any(|p| p == "src/hello.ts" || p == "src/renamed.ts"),
            "expected watched file update under src/, got: {collected:?}"
        );
        assert!(
            !collected.iter().any(|p| {
                p.contains("node_modules") || p.contains(".git/objects") || p.contains(".nsh")
            }),
            "ignored path leaked into update: {collected:?}"
        );

        let obs_id = manager.detach_sync(handle.id());
        delivery.release_subscription(source_id, handle.id());
        manager.release_barrier(obs_id).await;
        assert_eq!(manager.active_subscription_count(), 0);
        let _: Result<(), OutboundSendError> = Ok(());
    }
}
