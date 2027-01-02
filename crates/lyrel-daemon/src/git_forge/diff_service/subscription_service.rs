//! Compare-key aggregated diff subscriptions, `FileObserverService` debounced recompute,
//! and `256 KiB` binary `0x40`–`0x42` frame batching.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex};

use lyrel_protocol::binary::diff::{
    DiffBegin, DiffBodies, DiffBody, DiffContentKind, DiffEnd, DiffEntry, DiffFrame,
    encode_diff_frame,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::checkout_ops::CheckoutOpError;
use crate::context::SessionFrameSink;
use crate::file_guard::DaemonStateGuard;
use crate::file_observer::{
    FileObservationPrecision, FileObserverConfig, FileObserverEvent, FileObserverService,
    IgnoreRules, SubscribeOptions, SubscriptionId as ObserverSubId,
};
use crate::owned_subscriptions::SourceId;

use super::git_diff_runner::{CachedFileRecord, ComputedDiffRevision, compute_diff_revision};
use super::{CompareSpec, DiffServiceConfig};

/// Active subscriber registered inside a [`CompareGroup`].
struct GroupSubscriber {
    subscription_id: String,
    source_id: SourceId,
    slot: u8,
    sender: Arc<dyn SessionFrameSink>,
    last_revision: u64,
}

/// Shared state aggregated across all subscribers watching one `compare_key`.
struct CompareGroup {
    spec: CompareSpec,
    revision: u64,
    committed: u64,
    last_digest: String,
    record_cache: BTreeMap<String, CachedFileRecord>,
    latest: Option<ComputedDiffRevision>,
    subscribers: HashMap<String, GroupSubscriber>,
    observer_sub_id: Option<ObserverSubId>,
    recompute_notify: Arc<Notify>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct DiffServiceInner {
    groups: HashMap<String, CompareGroup>,
    sub_to_group: HashMap<String, String>,
    source_slots: HashMap<SourceId, BTreeSet<u8>>,
}

/// Snapshot diagnostics exposed for testing & observability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffServiceStats {
    /// Number of active `compare`-key groups.
    pub active_groups: usize,
    /// Total active subscriptions across all groups.
    pub active_subscriptions: usize,
    /// Number of cached file records across all active groups.
    pub cached_records: usize,
}

/// Service owning `compare`-key aggregated diff subscriptions, `RecordCache`, UTF-16 highlighting,
/// `FileObserverService` triggers, and `256 KiB` binary frame batching.
pub struct DiffService {
    config: DiffServiceConfig,
    observer: Arc<FileObserverService>,
    file_guard: Arc<DaemonStateGuard>,
    inner: Mutex<DiffServiceInner>,
}

impl DiffService {
    /// Creates a new [`DiffService`] with a dedicated [`FileObserverService`].
    pub fn new(config: DiffServiceConfig, file_guard: Arc<DaemonStateGuard>) -> Self {
        let observer = Arc::new(FileObserverService::new(FileObserverConfig::default()));
        Self::with_observer(config, observer, file_guard)
    }

    /// Creates a new [`DiffService`] sharing an existing [`FileObserverService`].
    pub fn with_observer(
        config: DiffServiceConfig,
        observer: Arc<FileObserverService>,
        file_guard: Arc<DaemonStateGuard>,
    ) -> Self {
        Self {
            config,
            observer,
            file_guard,
            inner: Mutex::new(DiffServiceInner::default()),
        }
    }

    /// Returns the underlying [`DiffServiceConfig`].
    pub fn config(&self) -> &DiffServiceConfig {
        &self.config
    }

    /// Returns current active group/subscription/cache diagnostics.
    pub fn stats(&self) -> DiffServiceStats {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cached_records = guard.groups.values().map(|g| g.record_cache.len()).sum();
        DiffServiceStats {
            active_groups: guard.groups.len(),
            active_subscriptions: guard.sub_to_group.len(),
            cached_records,
        }
    }

    /// Allocates a free slot byte (`0..=255`) for `source_id`.
    pub fn allocate_slot(&self, source_id: SourceId) -> Option<u8> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let used = guard.source_slots.entry(source_id).or_default();
        (0u8..=u8::MAX).find(|&candidate| used.insert(candidate))
    }

    /// Releases a previously allocated slot byte for `source_id`.
    pub(crate) fn release_slot(&self, source_id: SourceId, slot: u8) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::release_slot_locked(&mut guard, source_id, slot);
    }

    fn release_slot_locked(guard: &mut DiffServiceInner, source_id: SourceId, slot: u8) {
        if let Some(set) = guard.source_slots.get_mut(&source_id) {
            set.remove(&slot);
            if set.is_empty() {
                guard.source_slots.remove(&source_id);
            }
        }
    }

    /// Computes a one-shot diff snapshot without registering a persistent subscription.
    pub fn compute_once(
        &self,
        spec: &CompareSpec,
    ) -> Result<ComputedDiffRevision, CheckoutOpError> {
        let mut cache = BTreeMap::new();
        Ok(compute_diff_revision(
            spec,
            1,
            &mut cache,
            &self.config,
            &self.file_guard,
        ))
    }

    /// Registers a subscriber under `spec.compare_key()`, starts the shared
    /// [`FileObserverService`] watch on the first subscriber, computes (or reuses) the current
    /// revision, and returns `(compare_key, computed)`.
    #[allow(clippy::too_many_arguments)]
    pub async fn subscribe(
        self: &Arc<Self>,
        subscription_id: String,
        source_id: SourceId,
        slot: u8,
        spec: CompareSpec,
        sender: Arc<dyn SessionFrameSink>,
    ) -> Result<(String, ComputedDiffRevision), CheckoutOpError> {
        let compare_key = spec.compare_key();
        let (is_new_group, group_cancel, recompute_notify) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let is_new = !guard.groups.contains_key(&compare_key);
            let group = guard
                .groups
                .entry(compare_key.clone())
                .or_insert_with(|| CompareGroup {
                    spec: spec.clone(),
                    revision: 0,
                    committed: 0,
                    last_digest: String::new(),
                    record_cache: BTreeMap::new(),
                    latest: None,
                    subscribers: HashMap::new(),
                    observer_sub_id: None,
                    recompute_notify: Arc::new(Notify::new()),
                    cancel: CancellationToken::new(),
                });
            group.subscribers.insert(
                subscription_id.clone(),
                GroupSubscriber {
                    subscription_id: subscription_id.clone(),
                    source_id,
                    slot,
                    sender: sender.clone(),
                    last_revision: 0,
                },
            );
            let cancel_clone = group.cancel.clone();
            let notify_clone = Arc::clone(&group.recompute_notify);
            guard
                .sub_to_group
                .insert(subscription_id.clone(), compare_key.clone());
            (is_new, cancel_clone, notify_clone)
        };

        // Compute (or reuse) revision in `spawn_blocking`.
        let svc_for_compute = Arc::clone(self);
        let key_for_compute = compare_key.clone();
        let spec_for_compute = spec.clone();
        let computed = tokio::task::spawn_blocking(move || {
            svc_for_compute.recompute_group_locked(&key_for_compute, &spec_for_compute, false)
        })
        .await
        .map_err(|e| CheckoutOpError::new("internal_error", e.to_string()))?;

        // On first subscriber for this compare_key, attach `FileObserverService` watcher & debounce worker.
        if is_new_group {
            let svc_cb = Arc::clone(self);
            let key_cb = compare_key.clone();
            let notify_cb = Arc::clone(&recompute_notify);
            let mut opts = SubscribeOptions::new(spec.cwd.clone());
            opts.precision = FileObservationPrecision::Changes;
            opts.ignore = IgnoreRules::default_workspace();
            opts.cancel = group_cancel.child_token();
            opts.max_attempts = Some(1);

            let observer_res = self
                .observer
                .subscribe(
                    opts,
                    Arc::new(move |ev| match ev {
                        FileObserverEvent::Change { .. } | FileObserverEvent::Audit { .. } => {
                            notify_cb.notify_one();
                        }
                        FileObserverEvent::Error { fatal: true, .. } => {
                            notify_cb.notify_one();
                        }
                        _ => {}
                    }),
                )
                .await;

            if let Ok(obs_id) = observer_res {
                let mut should_unsub = false;
                {
                    let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(group) = guard.groups.get_mut(&key_cb) {
                        group.observer_sub_id = Some(obs_id);
                    } else {
                        should_unsub = true;
                    }
                }
                if should_unsub {
                    let _ = self.observer.unsubscribe(&obs_id).await;
                } else {
                    let debounce = self.config.recompute_debounce;
                    tokio::spawn(async move {
                        loop {
                            tokio::select! {
                                () = group_cancel.cancelled() => break,
                                () = recompute_notify.notified() => {
                                    tokio::select! {
                                        () = group_cancel.cancelled() => break,
                                        () = tokio::time::sleep(debounce) => {}
                                    }
                                    let svc_run = Arc::clone(&svc_cb);
                                    let key_run = key_cb.clone();
                                    let _ = svc_run.recompute_and_broadcast(&key_run).await;
                                }
                            }
                        }
                    });
                }
            }
        }

        Ok((compare_key, computed))
    }

    /// Encodes and pushes the initial full snapshot (`base_revision = 0`) for `subscription_id`.
    pub fn push_initial_snapshot(
        &self,
        compare_key: &str,
        subscription_id: &str,
        slot: u8,
        computed: &ComputedDiffRevision,
        sender: &dyn SessionFrameSink,
    ) {
        let frames = encode_revision_frames(slot, 0, computed, &self.config);
        for frame in frames {
            let _ = sender.send_binary(frame);
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(group) = guard.groups.get_mut(compare_key) {
            group.committed = group.committed.max(computed.revision);
            if let Some(sub) = group.subscribers.get_mut(subscription_id) {
                sub.last_revision = computed.revision;
            }
        }
    }

    /// Recomputes `compare_key` and broadcasts incremental binary `diff` frames to subscribers
    /// when the revision changed. Returns `true` if a new revision was pushed.
    pub async fn recompute_and_broadcast(self: &Arc<Self>, compare_key: &str) -> bool {
        let spec_opt = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.groups.get(compare_key).map(|g| g.spec.clone())
        };
        let Some(spec) = spec_opt else {
            return false;
        };
        let svc_blocking = Arc::clone(self);
        let key_blocking = compare_key.to_owned();
        let Ok(Some(computed)) = tokio::task::spawn_blocking(move || {
            svc_blocking.recompute_group_locked_inner(&key_blocking, &spec, true)
        })
        .await
        else {
            return false;
        };

        let targets: Vec<(String, u8, u64, Arc<dyn SessionFrameSink>)> = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(group) = guard.groups.get(compare_key) else {
                return false;
            };
            group
                .subscribers
                .values()
                .filter(|s| s.last_revision > 0 && s.last_revision < computed.revision)
                .map(|s| {
                    (
                        s.subscription_id.clone(),
                        s.slot,
                        s.last_revision,
                        s.sender.clone(),
                    )
                })
                .collect()
        };

        let mut pushed = false;
        for (sub_id, slot, base_rev, sender) in targets {
            let frames = encode_revision_frames(slot, base_rev, &computed, &self.config);
            for frame in frames {
                let _ = sender.send_binary(frame);
            }
            pushed = true;
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(group) = guard.groups.get_mut(compare_key) {
                group.committed = group.committed.max(computed.revision);
                if let Some(sub) = group.subscribers.get_mut(&sub_id) {
                    sub.last_revision = computed.revision;
                }
            }
        }
        pushed
    }

    fn recompute_group_locked(
        &self,
        compare_key: &str,
        spec: &CompareSpec,
        only_if_changed: bool,
    ) -> ComputedDiffRevision {
        let (next_rev, mut cache_copy, prev_digest, cached_latest) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match guard.groups.get(compare_key) {
                Some(g) => (
                    g.revision + 1,
                    g.record_cache.clone(),
                    g.last_digest.clone(),
                    g.latest.clone(),
                ),
                None => (1, BTreeMap::new(), String::new(), None),
            }
        };

        let computed = compute_diff_revision(
            spec,
            next_rev,
            &mut cache_copy,
            &self.config,
            &self.file_guard,
        );

        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let Some(group) = guard.groups.get_mut(compare_key) else {
            return computed;
        };

        if only_if_changed && !prev_digest.is_empty() && computed.digest == prev_digest {
            return cached_latest.unwrap_or(computed);
        }
        if !only_if_changed
            && !prev_digest.is_empty()
            && computed.digest == prev_digest
            && let Some(existing) = group.latest.clone()
        {
            return existing;
        }

        group.revision = computed.revision;
        group.last_digest = computed.digest.clone();
        group.record_cache = cache_copy;
        group.latest = Some(computed.clone());
        computed
    }

    fn recompute_group_locked_inner(
        &self,
        compare_key: &str,
        spec: &CompareSpec,
        only_if_changed: bool,
    ) -> Option<ComputedDiffRevision> {
        let (next_rev, mut cache_copy, prev_digest) = {
            let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let g = guard.groups.get(compare_key)?;
            (
                g.revision + 1,
                g.record_cache.clone(),
                g.last_digest.clone(),
            )
        };
        let computed = compute_diff_revision(
            spec,
            next_rev,
            &mut cache_copy,
            &self.config,
            &self.file_guard,
        );
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let group = guard.groups.get_mut(compare_key)?;
        if only_if_changed && !prev_digest.is_empty() && computed.digest == prev_digest {
            return None;
        }
        group.revision = computed.revision;
        group.last_digest = computed.digest.clone();
        group.record_cache = cache_copy;
        group.latest = Some(computed.clone());
        Some(computed)
    }

    /// Removes one subscriber by `subscription_id`; tears down its `CompareGroup` and
    /// `FileObserverService` watch when the last subscriber leaves.
    pub fn unsubscribe(&self, subscription_id: &str) -> bool {
        let (found, observer_to_stop) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(compare_key) = guard.sub_to_group.remove(subscription_id) else {
                return false;
            };
            let mut obs_stop = None;
            let mut remove_group = false;
            if let Some(group) = guard.groups.get_mut(&compare_key) {
                if let Some(sub) = group.subscribers.remove(subscription_id) {
                    Self::release_slot_locked(&mut guard, sub.source_id, sub.slot);
                }
                if let Some(group) = guard.groups.get_mut(&compare_key)
                    && group.subscribers.is_empty()
                {
                    group.cancel.cancel();
                    obs_stop = group.observer_sub_id.take();
                    remove_group = true;
                }
            }
            if remove_group {
                guard.groups.remove(&compare_key);
            }
            (true, obs_stop)
        };

        if let Some(obs_id) = observer_to_stop {
            let observer = Arc::clone(&self.observer);
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(async move {
                    let _ = observer.unsubscribe(&obs_id).await;
                });
            }
        }
        found
    }

    /// Cancels and awaits teardown of all diff subscriptions & watchers rooted at or inside `cwd`.
    pub async fn unsubscribe_cwd(&self, cwd: &Path) {
        let resolved = std::fs::canonicalize(cwd)
            .map(|p| crate::file_guard::resolve_best_effort(&p))
            .unwrap_or_else(|_| crate::file_guard::resolve_best_effort(cwd));
        let target_key = crate::git_root_watcher::lexical_project_root_key(&resolved);
        let raw_key = crate::git_root_watcher::lexical_project_root_key(cwd);
        let matches_target = |group_cwd: &Path| {
            let gk = crate::git_root_watcher::lexical_project_root_key(group_cwd);
            [&target_key, &raw_key]
                .into_iter()
                .any(|tk| !tk.is_empty() && (gk == *tk || gk.starts_with(&format!("{tk}/"))))
        };

        let (cancels, obs_ids) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let matching_keys: Vec<String> = guard
                .groups
                .iter()
                .filter_map(|(k, g)| matches_target(&g.spec.cwd).then_some(k.clone()))
                .collect();
            let mut cancels = Vec::new();
            let mut obs_ids = Vec::new();
            for key in matching_keys {
                if let Some(mut group) = guard.groups.remove(&key) {
                    cancels.push(group.cancel.clone());
                    let subs: Vec<(String, SourceId, u8)> = group
                        .subscribers
                        .drain()
                        .map(|(sid, s)| (sid, s.source_id, s.slot))
                        .collect();
                    for (sid, src_id, slot) in subs {
                        guard.sub_to_group.remove(&sid);
                        Self::release_slot_locked(&mut guard, src_id, slot);
                    }
                    if let Some(obs_id) = group.observer_sub_id.take() {
                        obs_ids.push(obs_id);
                    }
                }
            }
            (cancels, obs_ids)
        };
        for cancel in cancels {
            cancel.cancel();
        }
        for obs_id in obs_ids {
            let _ = self.observer.unsubscribe(&obs_id).await;
        }
    }

    /// Gracefully shuts down all active diff subscriptions and file watchers.
    pub async fn shutdown(&self) {
        let (cancels, obs_ids) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let mut cancels = Vec::new();
            let mut obs_ids = Vec::new();
            for (_, mut group) in guard.groups.drain() {
                cancels.push(group.cancel.clone());
                if let Some(id) = group.observer_sub_id.take() {
                    obs_ids.push(id);
                }
            }
            guard.sub_to_group.clear();
            guard.source_slots.clear();
            (cancels, obs_ids)
        };
        for c in cancels {
            c.cancel();
        }
        for id in obs_ids {
            let _ = self.observer.unsubscribe(&id).await;
        }
    }
}

/// Batches and encodes a [`ComputedDiffRevision`] into binary `0x40`–`0x42` frames obeying
/// `config.batch_bytes` (`DIFF_BATCH_BYTES = 256 KiB` by default).
pub fn encode_revision_frames(
    slot: u8,
    base_revision: u64,
    computed: &ComputedDiffRevision,
    config: &DiffServiceConfig,
) -> Vec<bytes::Bytes> {
    let mut frames = Vec::new();
    let is_incremental = base_revision > 0 && base_revision < computed.revision;
    let omitted_set: BTreeSet<&str> = computed.omitted.iter().map(String::as_str).collect();

    // Select bodies to include in this emission.
    let mut bodies_to_send: Vec<DiffBody> = Vec::new();
    let mut sent_paths: BTreeSet<&str> = BTreeSet::new();
    for entry in &computed.entries {
        if entry.content == DiffContentKind::Binary || omitted_set.contains(entry.path.as_str()) {
            continue;
        }
        if is_incremental && !computed.changed_paths.contains(&entry.path) {
            continue;
        }
        if let Some(body) = computed.bodies.get(&entry.path) {
            bodies_to_send.push(body.clone());
            sent_paths.insert(entry.path.as_str());
        }
    }

    let entries: Vec<DiffEntry> = computed
        .entries
        .iter()
        .map(|e| DiffEntry {
            path: e.path.clone(),
            old_path: e.old_path.clone(),
            change: e.change,
            content: e.content,
            additions: e.additions,
            deletions: e.deletions,
            body: e.content == DiffContentKind::Text && sent_paths.contains(e.path.as_str()),
        })
        .collect();

    // 0x40 Begin
    let begin = DiffFrame::Begin(DiffBegin {
        slot,
        revision: computed.revision,
        base_revision: if is_incremental { base_revision } else { 0 },
        base_sha: computed.base_sha.clone(),
        head_sha: computed.head_sha.clone(),
        merge_base_sha: computed.merge_base_sha.clone(),
        entries,
    });
    if let Ok(encoded) = encode_diff_frame(&begin) {
        frames.push(encoded);
    }

    // 0x41 Bodies packed strictly into batches <= `config.batch_bytes` (256 KiB default).
    let batch_limit = config.batch_bytes.max(1024);
    let mut current_batch: Vec<DiffBody> = Vec::new();
    let mut current_est_bytes: usize = 16;

    for body in bodies_to_send {
        let single_len = encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
            slot,
            revision: computed.revision,
            files: vec![body.clone()],
        }))
        .map(|b| b.len())
        .unwrap_or(0);

        if !current_batch.is_empty() && current_est_bytes.saturating_add(single_len) > batch_limit {
            if let Ok(encoded) = encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
                slot,
                revision: computed.revision,
                files: std::mem::take(&mut current_batch),
            })) {
                frames.push(encoded);
            }
            current_est_bytes = 16;
        }
        current_est_bytes = current_est_bytes.saturating_add(single_len);
        current_batch.push(body);
    }

    if !current_batch.is_empty()
        && let Ok(encoded) = encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
            slot,
            revision: computed.revision,
            files: current_batch,
        }))
    {
        frames.push(encoded);
    }

    // 0x42 End
    let end = DiffFrame::End(DiffEnd {
        slot,
        revision: computed.revision,
        diff_too_large: computed.diff_too_large,
        omitted: computed.omitted.clone(),
        error: computed.error.clone(),
    });
    if let Ok(encoded) = encode_diff_frame(&end) {
        frames.push(encoded);
    }

    frames
}
