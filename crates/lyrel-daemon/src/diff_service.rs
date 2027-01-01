//! Real-time binary `diff` subscription subsystem (`0x40`–`0x42`, `256 KiB` batching,
//! Rust UTF-16 syntax highlighting, `compare`-key aggregation, and `RecordCache`).
//!
//! Integrates with:
//! - [`crate::file_observer::FileObserverService`] for debounced worktree recomputation.
//! - [`crate::owned_subscriptions::SessionDelivery`] so every subscription is automatically
//!   cleaned up on disconnect, revocation, or explicit unsubscribe.
//! - [`lyrel_protocol::binary::diff`] for strict Paseo `v0.22.4` binary framing where all
//!   highlight run lengths are measured in **UTF-16 code units**.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_protocol::binary::diff::{
    DiffBegin, DiffBodies, DiffBody, DiffChange, DiffContentKind, DiffEnd, DiffEntry, DiffError,
    DiffErrorCode, DiffFrame, DiffHighlightStyle, DiffLineKind, DiffRun, DiffStreamHunk,
    DiffStreamLine, encode_diff_frame,
};
use lyrel_protocol::capabilities::SubscriptionOwnership;
use lyrel_protocol::limits::DIFF_BATCH_BYTES;
use lyrel_protocol::session::checkout_forge::{
    CheckoutDiffRequest, CheckoutForgeOutbound, DiffSubscribeRequest, SubscriptionIdOnly,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::checkout_ops::{CheckoutOpError, empty_tree_sha, validate_checkout_cwd};
use crate::file_guard::{CODE_PATH_FORBIDDEN, DAEMON_STATE_ACCESS_MESSAGE, DaemonStateGuard};
use crate::file_observer::{
    FileObservationPrecision, FileObserverConfig, FileObserverEvent, FileObserverService,
    IgnoreRules, SubscribeOptions, SubscriptionId as ObserverSubId,
};
use crate::git_cli::{GitRunOptions, SAFE_INSPECT_CONFIG, head_commit, run_git};
use crate::http_server::SharedDaemonState;
use crate::owned_subscriptions::SourceId;
use crate::ws_transport::{OutboundSender, send_rpc_error_pub, send_session_json_pub};

/// Default per-file body ceiling (`512 KiB`) before omitting the file body.
pub const DEFAULT_MAX_SINGLE_FILE_BODY_BYTES: usize = 512 * 1024;
/// Default aggregate body ceiling (`4 MiB`) before marking `diffTooLarge = true`.
pub const DEFAULT_MAX_TOTAL_BODY_BYTES: usize = 4 * 1024 * 1024;
/// Default debounce window for file-observer-triggered diff recomputation.
pub const DEFAULT_RECOMPUTE_DEBOUNCE: Duration = Duration::from_millis(60);
/// Default cap for untracked file reading during working-tree diffs (`256 KiB`).
const MAX_UNTRACKED_FILE_READ_BYTES: usize = 256 * 1024;

/// Configuration knobs for [`DiffService`].
#[derive(Debug, Clone)]
pub struct DiffServiceConfig {
    /// Target encoded size limit for each `0x41 Bodies` frame (`DIFF_BATCH_BYTES = 256 KiB`).
    pub batch_bytes: usize,
    /// Single-file encoded body limit; exceeding files are marked `omitted`.
    pub max_single_file_body_bytes: usize,
    /// Total encoded body limit across a revision; exceeding sets `diff_too_large = true`.
    pub max_total_body_bytes: usize,
    /// Debounce duration between watcher event bursts and recompute.
    pub recompute_debounce: Duration,
}

impl Default for DiffServiceConfig {
    fn default() -> Self {
        Self {
            batch_bytes: DIFF_BATCH_BYTES,
            max_single_file_body_bytes: DEFAULT_MAX_SINGLE_FILE_BODY_BYTES,
            max_total_body_bytes: DEFAULT_MAX_TOTAL_BODY_BYTES,
            recompute_debounce: DEFAULT_RECOMPUTE_DEBOUNCE,
        }
    }
}

/// Strips Windows `\\?\` / `\\.\` / `\\?\UNC\` verbatim prefixes and converts `\` to `/`.
pub fn strip_windows_verbatim_prefix(raw: &str) -> String {
    let slashed = raw.trim().replace('\\', "/");
    if let Some(rest) = slashed.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/unc/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/") {
        rest.to_owned()
    } else if let Some(rest) = slashed.strip_prefix("//./") {
        rest.to_owned()
    } else {
        slashed
    }
}

/// Normalizes a working directory path into a deterministic key (stripping `\\?\` and
/// normalizing `\` -> `/`).
pub fn normalize_diff_cwd_key(cwd: &Path) -> String {
    let resolved = crate::file_guard::resolve_best_effort(cwd);
    let mut s = strip_windows_verbatim_prefix(&resolved.to_string_lossy());
    while s.len() > 1 && s.ends_with('/') {
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    if cfg!(windows) {
        s.to_ascii_lowercase()
    } else {
        let bytes = s.as_bytes();
        if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
            s.replace_range(0..1, &s[0..1].to_ascii_lowercase());
        }
        s
    }
}

/// Normalizes a repo-relative path to POSIX `/` separators, stripping `\\?\`, `./`, and leading `/`.
pub fn normalize_diff_rel_path(raw: &str) -> String {
    let stripped = strip_windows_verbatim_prefix(raw);
    let mut s = stripped.as_str();
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s.to_owned()
}

/// Resolves the lowercase syntax extension from a path after normalizing Windows `\` and `\\?\`.
pub fn syntax_extension_for_path(path: &str) -> String {
    let norm = normalize_diff_rel_path(path);
    let basename = norm.rsplit('/').next().unwrap_or(&norm);
    match basename.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => ext.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Canonical diff comparison specification used as the aggregation key across subscribers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareSpec {
    /// Canonical working directory path.
    pub cwd: PathBuf,
    /// Normalized lowercase path key for deduplication.
    pub cwd_key: String,
    /// Compare mode (`"range"`, `"working_tree"`, `"staged"`, `"unstaged"`, `"commit"`).
    pub mode: String,
    /// Base git ref/SHA or sentinel (`"HEAD"`, `"INDEX"`, `""`).
    pub base: String,
    /// Head git ref/SHA or sentinel (`"WORKTREE"`, `"INDEX"`, `"HEAD"`).
    pub head: String,
    /// Optional explicit merge-base override or flag (`"true"`/`"false"`/`"<sha>"`).
    pub merge_base: Option<String>,
    /// Whether whitespace changes are ignored.
    pub ignore_whitespace: bool,
    /// Whether Rust UTF-16 syntax highlight runs are emitted.
    pub highlight: bool,
}

impl CompareSpec {
    /// Produces the deterministic aggregation key shared by identical subscribers.
    pub fn compare_key(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}|{}|{}",
            self.cwd_key,
            self.mode,
            self.base,
            self.head,
            self.merge_base.as_deref().unwrap_or(""),
            u8::from(self.ignore_whitespace),
            u8::from(self.highlight),
        )
    }

    /// Parses a [`DiffSubscribeRequest`] into a validated [`CompareSpec`].
    pub fn from_diff_subscribe(
        req: &DiffSubscribeRequest,
        file_guard: &DaemonStateGuard,
    ) -> Result<Self, CheckoutOpError> {
        let cwd = validate_checkout_cwd(&req.cwd, file_guard)?;
        let cwd_key = normalize_diff_cwd_key(&cwd);
        let base = req.base.trim().to_owned();
        let head = req.head.trim().to_owned();
        let mode = classify_range_mode(&base, &head);
        if mode == "range" {
            validate_ref_token(&base, "base")?;
            validate_ref_token(&head, "head")?;
        }
        let merge_base = req
            .merge_base
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if let Some(ref mb) = merge_base {
            validate_ref_token(mb, "mergeBase")?;
        }
        Ok(Self {
            cwd,
            cwd_key,
            mode,
            base,
            head,
            merge_base,
            ignore_whitespace: req.ignore_whitespace.unwrap_or(false),
            highlight: req.highlight.unwrap_or(true),
        })
    }

    /// Parses a [`CheckoutDiffRequest`] (`compare` JSON object or string) into a [`CompareSpec`].
    pub fn from_checkout_diff(
        req: &CheckoutDiffRequest,
        file_guard: &DaemonStateGuard,
    ) -> Result<Self, CheckoutOpError> {
        let cwd = validate_checkout_cwd(&req.cwd, file_guard)?;
        let cwd_key = normalize_diff_cwd_key(&cwd);

        let mut mode = "working_tree".to_owned();
        let mut base = "HEAD".to_owned();
        let mut head = "WORKTREE".to_owned();
        let mut merge_base = None;
        let mut ignore_whitespace = false;
        let mut highlight = true;

        match &req.compare {
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "staged" | "index" => {
                    mode = "staged".to_owned();
                    base = "HEAD".to_owned();
                    head = "INDEX".to_owned();
                }
                "unstaged" => {
                    mode = "unstaged".to_owned();
                    base = "INDEX".to_owned();
                    head = "WORKTREE".to_owned();
                }
                _ => {
                    mode = "working_tree".to_owned();
                    base = "HEAD".to_owned();
                    head = "WORKTREE".to_owned();
                }
            },
            Value::Object(map) => {
                ignore_whitespace = map
                    .get("ignoreWhitespace")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                highlight = map
                    .get("highlight")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                merge_base = map.get("mergeBase").and_then(|v| match v {
                    Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
                    Value::Bool(true) => Some("auto".to_owned()),
                    _ => None,
                });

                let raw_mode = map
                    .get("mode")
                    .or_else(|| map.get("kind"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());

                match raw_mode.as_deref() {
                    Some("staged") | Some("index") => {
                        mode = "staged".to_owned();
                        base = "HEAD".to_owned();
                        head = "INDEX".to_owned();
                    }
                    Some("unstaged") => {
                        mode = "unstaged".to_owned();
                        base = "INDEX".to_owned();
                        head = "WORKTREE".to_owned();
                    }
                    Some("working_tree") | Some("working") | Some("uncommitted") => {
                        mode = "working_tree".to_owned();
                        base = "HEAD".to_owned();
                        head = "WORKTREE".to_owned();
                    }
                    Some("commit") => {
                        let sha = map
                            .get("sha")
                            .or_else(|| map.get("commit"))
                            .or_else(|| map.get("head"))
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .ok_or_else(|| {
                                CheckoutOpError::new("invalid_compare", "commit sha is required")
                            })?;
                        validate_ref_token(sha, "sha")?;
                        mode = "commit".to_owned();
                        base = "".to_owned();
                        head = sha.to_owned();
                    }
                    _ => {
                        if let (Some(b), Some(h)) = (
                            map.get("base").and_then(Value::as_str),
                            map.get("head").and_then(Value::as_str),
                        ) {
                            base = b.trim().to_owned();
                            head = h.trim().to_owned();
                            mode = classify_range_mode(&base, &head);
                            if mode == "range" {
                                validate_ref_token(&base, "base")?;
                                validate_ref_token(&head, "head")?;
                            }
                        } else if let Some(b) = map
                            .get("base")
                            .or_else(|| map.get("baseRef"))
                            .and_then(Value::as_str)
                        {
                            base = b.trim().to_owned();
                            validate_ref_token(&base, "base")?;
                            head = "WORKTREE".to_owned();
                            mode = "working_tree_vs_ref".to_owned();
                        }
                    }
                }
            }
            _ => {}
        }

        Ok(Self {
            cwd,
            cwd_key,
            mode,
            base,
            head,
            merge_base,
            ignore_whitespace,
            highlight,
        })
    }
}

fn classify_range_mode(base: &str, head: &str) -> String {
    let b = base.to_ascii_uppercase();
    let h = head.to_ascii_uppercase();
    if (b == "HEAD" || b.is_empty())
        && matches!(h.as_str(), "WORKTREE" | "WORKING_TREE" | "UNCOMMITTED")
    {
        "working_tree".to_owned()
    } else if (b == "HEAD" || b.is_empty()) && h == "INDEX" {
        "staged".to_owned()
    } else if b == "INDEX" && matches!(h.as_str(), "WORKTREE" | "WORKING_TREE") {
        "unstaged".to_owned()
    } else if matches!(h.as_str(), "WORKTREE" | "WORKING_TREE") && !base.is_empty() {
        "working_tree_vs_ref".to_owned()
    } else {
        "range".to_owned()
    }
}

fn validate_ref_token(raw: &str, label: &str) -> Result<(), CheckoutOpError> {
    if raw.is_empty() || raw.starts_with('-') || raw.contains('\0') {
        return Err(CheckoutOpError::new(
            "invalid_compare",
            format!("invalid {label} ref"),
        ));
    }
    Ok(())
}

/// Cached per-file record stored in each [`CompareGroup`].
#[derive(Debug, Clone)]
pub struct CachedFileRecord {
    /// Content hash identifying metadata + raw unified diff + highlight setting.
    pub identity: String,
    /// Metadata entry for `0x40 Begin`.
    pub entry: DiffEntry,
    /// Parsed & syntax-highlighted body (`None` for binary or omitted files).
    pub body: Option<DiffBody>,
    /// Encoded wire byte size contribution of `body`.
    pub bytes: usize,
}

/// Complete computed revision snapshot for one [`CompareSpec`].
#[derive(Debug, Clone)]
pub struct ComputedDiffRevision {
    /// Monotonically increasing revision number.
    pub revision: u64,
    /// Resolved base SHA (empty string when absent).
    pub base_sha: String,
    /// Resolved head SHA (empty string when absent).
    pub head_sha: String,
    /// Resolved merge-base SHA (empty string when absent).
    pub merge_base_sha: String,
    /// Ordered metadata entries.
    pub entries: Vec<DiffEntry>,
    /// Bodies retained (excluding binary & omitted files).
    pub bodies: BTreeMap<String, DiffBody>,
    /// Paths omitted from body streaming due to size limits.
    pub omitted: Vec<String>,
    /// Whether aggregate diff exceeded `max_total_body_bytes`.
    pub diff_too_large: bool,
    /// Paths whose `identity` changed relative to the prior revision.
    pub changed_paths: BTreeSet<String>,
    /// Optional structured error.
    pub error: Option<DiffError>,
    /// Combined digest used to detect no-op recomputes.
    pub digest: String,
    /// Number of file records reused directly from `RecordCache`.
    pub cache_hits: usize,
    /// Number of file records freshly parsed/highlighted.
    pub cache_misses: usize,
}

/// Active subscriber registered inside a [`CompareGroup`].
struct GroupSubscriber {
    subscription_id: String,
    source_id: SourceId,
    slot: u8,
    sender: OutboundSender,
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
        sender: OutboundSender,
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
        sender: &OutboundSender,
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

        let targets: Vec<(String, u8, u64, OutboundSender)> = {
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
            [&target_key, &raw_key].into_iter().any(|tk| {
                !tk.is_empty() && (gk == *tk || gk.starts_with(&format!("{tk}/")))
            })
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

impl DiffService {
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

/// Computes a full [`ComputedDiffRevision`], updating `record_cache` in place and tracking
/// `cache_hits` / `cache_misses` / `changed_paths`.
pub fn compute_diff_revision(
    spec: &CompareSpec,
    revision: u64,
    record_cache: &mut BTreeMap<String, CachedFileRecord>,
    config: &DiffServiceConfig,
    file_guard: &DaemonStateGuard,
) -> ComputedDiffRevision {
    let cwd = &spec.cwd;
    if file_guard.is_path_refused(cwd, false) {
        return error_revision(
            revision,
            DiffErrorCode::InvalidCompare,
            DAEMON_STATE_ACCESS_MESSAGE.to_owned(),
        );
    }

    // Confirm cwd is inside a git repo.
    let top_out = run_git(
        ["rev-parse", "--show-toplevel"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    );
    if !top_out.as_ref().is_ok_and(|o| o.success()) {
        return error_revision(
            revision,
            DiffErrorCode::NotGitRepo,
            format!("not a git repository: {}", cwd.display()),
        );
    }

    let head_sha_opt = head_commit(cwd).ok().flatten();
    let empty_tree = empty_tree_sha(cwd).unwrap_or_default();

    let (base_sha, head_sha, merge_base_sha, mut raw_files) = match spec.mode.as_str() {
        "working_tree" => {
            let base = head_sha_opt.clone().unwrap_or_else(|| empty_tree.clone());
            let mut files =
                collect_git_diff_files(cwd, &base, None, false, spec.ignore_whitespace, file_guard);
            append_untracked_files(cwd, &mut files, file_guard);
            (base, "WORKTREE".to_owned(), String::new(), files)
        }
        "staged" => {
            let base = head_sha_opt.clone().unwrap_or_else(|| empty_tree.clone());
            let files =
                collect_git_diff_files(cwd, &base, None, true, spec.ignore_whitespace, file_guard);
            (base, "INDEX".to_owned(), String::new(), files)
        }
        "unstaged" => {
            let files = collect_git_diff_files(
                cwd,
                "INDEX",
                None,
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (
                "INDEX".to_owned(),
                "WORKTREE".to_owned(),
                String::new(),
                files,
            )
        }
        "working_tree_vs_ref" => {
            let Some(base_sha) = resolve_ref_sha(cwd, &spec.base) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("ref not found: {}", spec.base),
                );
            };
            let mut files = collect_git_diff_files(
                cwd,
                &base_sha,
                None,
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            append_untracked_files(cwd, &mut files, file_guard);
            (base_sha, "WORKTREE".to_owned(), String::new(), files)
        }
        "commit" => {
            let rev_out = run_git(
                [
                    "rev-list",
                    "--parents",
                    "--max-count=1",
                    "--end-of-options",
                    &spec.head,
                ],
                GitRunOptions {
                    cwd: Some(cwd),
                    config_overrides: SAFE_INSPECT_CONFIG,
                    ..Default::default()
                },
            );
            let Ok(out) = rev_out else {
                return error_revision(
                    revision,
                    DiffErrorCode::Unknown,
                    "failed to run git rev-list".to_owned(),
                );
            };
            if !out.success() {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("commit not found: {}", spec.head),
                );
            }
            let text = out.stdout_lossy();
            let mut tokens = text.split_whitespace();
            let Some(resolved_head) = tokens.next().map(ToOwned::to_owned) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    "commit not found".to_owned(),
                );
            };
            let base_sha = tokens
                .next()
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| empty_tree.clone());
            let files = collect_git_diff_files(
                cwd,
                &base_sha,
                Some(&resolved_head),
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (base_sha, resolved_head, String::new(), files)
        }
        _ => {
            let Some(base_sha) = resolve_ref_sha(cwd, &spec.base) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("base ref not found: {}", spec.base),
                );
            };
            let Some(head_sha) = resolve_ref_sha(cwd, &spec.head) else {
                return error_revision(
                    revision,
                    DiffErrorCode::RefNotFound,
                    format!("head ref not found: {}", spec.head),
                );
            };
            let (effective_base, merge_base_sha) = if let Some(ref mb_opt) = spec.merge_base {
                if mb_opt == "auto" {
                    let mb = compute_merge_base(cwd, &base_sha, &head_sha).unwrap_or_default();
                    if mb.is_empty() {
                        (base_sha.clone(), String::new())
                    } else {
                        (mb.clone(), mb)
                    }
                } else if let Some(mb) = resolve_ref_sha(cwd, mb_opt) {
                    (mb.clone(), mb)
                } else {
                    (base_sha.clone(), String::new())
                }
            } else {
                (base_sha.clone(), String::new())
            };
            let files = collect_git_diff_files(
                cwd,
                &effective_base,
                Some(&head_sha),
                false,
                spec.ignore_whitespace,
                file_guard,
            );
            (base_sha, head_sha, merge_base_sha, files)
        }
    };

    raw_files.sort_by(|a, b| a.path.cmp(&b.path));

    let mut entries = Vec::with_capacity(raw_files.len());
    let mut bodies = BTreeMap::new();
    let mut omitted = Vec::new();
    let mut changed_paths = BTreeSet::new();
    let mut next_cache: BTreeMap<String, CachedFileRecord> = BTreeMap::new();
    let mut total_body_bytes: usize = 0;
    let mut diff_too_large = false;
    let mut cache_hits = 0usize;
    let mut cache_misses = 0usize;
    let mut digest_hasher = Sha256::new();

    digest_hasher.update(base_sha.as_bytes());
    digest_hasher.update(b"\0");
    digest_hasher.update(head_sha.as_bytes());
    digest_hasher.update(b"\0");
    digest_hasher.update(merge_base_sha.as_bytes());
    digest_hasher.update(b"\0");

    for rf in raw_files {
        let identity = compute_file_identity(&rf, spec.highlight);
        digest_hasher.update(rf.path.as_bytes());
        digest_hasher.update(b"=");
        digest_hasher.update(identity.as_bytes());
        digest_hasher.update(b"\n");

        let cached_opt = record_cache
            .get(&rf.path)
            .filter(|c| c.identity == identity);
        let mut record = if let Some(hit) = cached_opt {
            cache_hits += 1;
            hit.clone()
        } else {
            cache_misses += 1;
            changed_paths.insert(rf.path.clone());
            if rf.is_binary {
                CachedFileRecord {
                    identity,
                    entry: DiffEntry {
                        path: rf.path.clone(),
                        old_path: rf.old_path.clone(),
                        change: rf.change,
                        content: DiffContentKind::Binary,
                        additions: 0,
                        deletions: 0,
                        body: false,
                    },
                    body: None,
                    bytes: 0,
                }
            } else {
                let hunks = parse_unified_diff_hunks(&rf.patch, &rf.path, spec.highlight);
                let mut additions = 0u64;
                let mut deletions = 0u64;
                for h in &hunks {
                    for l in &h.lines {
                        match l.kind {
                            DiffLineKind::Add => additions += 1,
                            DiffLineKind::Remove => deletions += 1,
                            _ => {}
                        }
                    }
                }
                let body = DiffBody {
                    path: rf.path.clone(),
                    hunks,
                };
                let est_bytes = estimate_body_bytes(&body);
                CachedFileRecord {
                    identity,
                    entry: DiffEntry {
                        path: rf.path.clone(),
                        old_path: rf.old_path.clone(),
                        change: rf.change,
                        content: DiffContentKind::Text,
                        additions,
                        deletions,
                        body: true,
                    },
                    body: Some(body),
                    bytes: est_bytes,
                }
            }
        };

        if record.entry.content == DiffContentKind::Binary {
            record.entry.body = false;
        } else if record.bytes > config.max_single_file_body_bytes {
            record.entry.body = false;
            omitted.push(rf.path.clone());
        } else if total_body_bytes.saturating_add(record.bytes) > config.max_total_body_bytes {
            record.entry.body = false;
            omitted.push(rf.path.clone());
            diff_too_large = true;
        } else {
            total_body_bytes = total_body_bytes.saturating_add(record.bytes);
            if let Some(ref b) = record.body {
                bodies.insert(rf.path.clone(), b.clone());
            }
        }

        entries.push(record.entry.clone());
        next_cache.insert(rf.path, record);
    }

    // Track deleted paths removed since the prior revision.
    for old_path in record_cache.keys() {
        if !next_cache.contains_key(old_path) {
            changed_paths.insert(old_path.clone());
        }
    }

    *record_cache = next_cache;
    let digest = format!("{:x}", digest_hasher.finalize());

    ComputedDiffRevision {
        revision,
        base_sha,
        head_sha,
        merge_base_sha,
        entries,
        bodies,
        omitted,
        diff_too_large,
        changed_paths,
        error: None,
        digest,
        cache_hits,
        cache_misses,
    }
}

fn error_revision(revision: u64, code: DiffErrorCode, message: String) -> ComputedDiffRevision {
    ComputedDiffRevision {
        revision,
        base_sha: String::new(),
        head_sha: String::new(),
        merge_base_sha: String::new(),
        entries: Vec::new(),
        bodies: BTreeMap::new(),
        omitted: Vec::new(),
        diff_too_large: false,
        changed_paths: BTreeSet::new(),
        error: Some(DiffError {
            code,
            message: message.clone(),
        }),
        digest: format!("error:{code:?}:{message}"),
        cache_hits: 0,
        cache_misses: 0,
    }
}

fn compute_file_identity(rf: &RawFileDiff, highlight: bool) -> String {
    let mut h = Sha256::new();
    h.update(rf.path.as_bytes());
    h.update(b"\0");
    h.update(rf.old_path.as_deref().unwrap_or("").as_bytes());
    h.update(b"\0");
    h.update([rf.change as u8, u8::from(rf.is_binary), u8::from(highlight)]);
    h.update(b"\0");
    h.update(rf.patch.as_bytes());
    format!("{:x}", h.finalize())
}

fn estimate_body_bytes(body: &DiffBody) -> usize {
    encode_diff_frame(&DiffFrame::Bodies(DiffBodies {
        slot: 0,
        revision: 1,
        files: vec![body.clone()],
    }))
    .map(|b| b.len())
    .unwrap_or_else(|_| body.path.len() + 64)
}

fn resolve_ref_sha(cwd: &Path, rev: &str) -> Option<String> {
    let out = run_git(
        ["rev-parse", "--verify", "--end-of-options", rev],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() { None } else { Some(sha) }
}

fn compute_merge_base(cwd: &Path, base: &str, head: &str) -> Option<String> {
    let out = run_git(
        ["merge-base", base, head],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()?;
    if !out.success() {
        return None;
    }
    let sha = out.stdout_lossy().trim().to_owned();
    if sha.is_empty() { None } else { Some(sha) }
}

struct RawFileDiff {
    path: String,
    old_path: Option<String>,
    change: DiffChange,
    is_binary: bool,
    patch: String,
}

fn collect_git_diff_files(
    cwd: &Path,
    base: &str,
    head: Option<&str>,
    cached: bool,
    ignore_whitespace: bool,
    file_guard: &DaemonStateGuard,
) -> Vec<RawFileDiff> {
    let mut name_args = vec![
        "diff".to_owned(),
        "--name-status".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        "--no-textconv".to_owned(),
    ];
    if cached {
        name_args.push("--cached".to_owned());
    }
    if ignore_whitespace {
        name_args.push("-w".to_owned());
    }
    if base != "INDEX" {
        name_args.push(base.to_owned());
    }
    if let Some(h) = head {
        name_args.push(h.to_owned());
    }

    let Ok(ns_out) = run_git(
        &name_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return Vec::new();
    };
    if !ns_out.success() {
        return Vec::new();
    }

    let mut numstat_args = vec![
        "diff".to_owned(),
        "--numstat".to_owned(),
        "-z".to_owned(),
        "--no-ext-diff".to_owned(),
        "--no-textconv".to_owned(),
    ];
    if cached {
        numstat_args.push("--cached".to_owned());
    }
    if ignore_whitespace {
        numstat_args.push("-w".to_owned());
    }
    if base != "INDEX" {
        numstat_args.push(base.to_owned());
    }
    if let Some(h) = head {
        numstat_args.push(h.to_owned());
    }

    let binary_paths = run_git(
        &numstat_args,
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    )
    .ok()
    .filter(|o| o.success())
    .map(|o| parse_binary_paths_numstat_z(&o.stdout))
    .unwrap_or_default();

    let mut out = Vec::new();
    let mut parts = ns_out.stdout.split(|b| *b == 0);
    while let Some(status_raw) = parts.next() {
        if status_raw.is_empty() {
            continue;
        }
        let status = String::from_utf8_lossy(status_raw);
        let first_path = match parts.next() {
            Some(p) if !p.is_empty() => normalize_diff_rel_path(&String::from_utf8_lossy(p)),
            _ => continue,
        };
        let (change, path, old_path) = if status.starts_with('R') {
            let new_path = match parts.next() {
                Some(p) if !p.is_empty() => normalize_diff_rel_path(&String::from_utf8_lossy(p)),
                _ => first_path.clone(),
            };
            (DiffChange::Renamed, new_path, Some(first_path))
        } else if status.starts_with('A') {
            (DiffChange::Added, first_path, None)
        } else if status.starts_with('D') {
            (DiffChange::Deleted, first_path, None)
        } else {
            (DiffChange::Modified, first_path, None)
        };

        if file_guard.is_refused(cwd, Some(&path), false) {
            continue;
        }

        let is_binary = binary_paths.contains(&path);
        let patch = if is_binary {
            String::new()
        } else {
            let mut p_args = vec![
                "diff".to_owned(),
                "--no-ext-diff".to_owned(),
                "--no-color".to_owned(),
                "--no-textconv".to_owned(),
            ];
            if cached {
                p_args.push("--cached".to_owned());
            }
            if ignore_whitespace {
                p_args.push("-w".to_owned());
            }
            if base != "INDEX" {
                p_args.push(base.to_owned());
            }
            if let Some(h) = head {
                p_args.push(h.to_owned());
            }
            p_args.push("--".to_owned());
            if let Some(ref old_p) = old_path {
                p_args.push(old_p.clone());
            }
            p_args.push(path.clone());

            run_git(
                &p_args,
                GitRunOptions {
                    cwd: Some(cwd),
                    config_overrides: SAFE_INSPECT_CONFIG,
                    ..Default::default()
                },
            )
            .ok()
            .filter(|o| o.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
        };

        out.push(RawFileDiff {
            path,
            old_path,
            change,
            is_binary,
            patch,
        });
    }
    out
}

fn parse_binary_paths_numstat_z(bytes: &[u8]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut parts = bytes.split(|b| *b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let line = String::from_utf8_lossy(raw);
        let mut cols = line.splitn(3, '\t');
        let Some(add_s) = cols.next() else { continue };
        let Some(del_s) = cols.next() else { continue };
        let Some(path_part) = cols.next() else {
            continue;
        };
        let is_binary = add_s == "-" || del_s == "-";
        let path = if path_part.is_empty() {
            let _old = parts.next();
            parts
                .next()
                .map(|p| normalize_diff_rel_path(&String::from_utf8_lossy(p)))
                .unwrap_or_default()
        } else {
            normalize_diff_rel_path(path_part)
        };
        if is_binary && !path.is_empty() {
            set.insert(path);
        }
    }
    set
}

fn append_untracked_files(cwd: &Path, out: &mut Vec<RawFileDiff>, file_guard: &DaemonStateGuard) {
    let existing: BTreeSet<String> = out.iter().map(|r| r.path.clone()).collect();
    let Ok(ls_out) = run_git(
        ["ls-files", "--others", "--exclude-standard", "-z"],
        GitRunOptions {
            cwd: Some(cwd),
            config_overrides: SAFE_INSPECT_CONFIG,
            ..Default::default()
        },
    ) else {
        return;
    };
    if !ls_out.success() {
        return;
    }
    for raw in ls_out.stdout.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        let rel = normalize_diff_rel_path(&String::from_utf8_lossy(raw));
        if rel.is_empty() || existing.contains(&rel) || file_guard.is_refused(cwd, Some(&rel), false) {
            continue;
        }
        let full = cwd.join(&rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(file_bytes) = read_file_bounded(&full, MAX_UNTRACKED_FILE_READ_BYTES) else {
            continue;
        };
        if file_bytes.contains(&0) {
            out.push(RawFileDiff {
                path: rel,
                old_path: None,
                change: DiffChange::Added,
                is_binary: true,
                patch: String::new(),
            });
            continue;
        }
        let text = String::from_utf8_lossy(&file_bytes);
        let lines: Vec<&str> = text.lines().collect();
        let line_count = lines.len();
        let mut patch = format!("@@ -0,0 +1,{line_count} @@\n");
        for l in lines {
            patch.push('+');
            patch.push_str(l);
            patch.push('\n');
        }
        out.push(RawFileDiff {
            path: rel,
            old_path: None,
            change: DiffChange::Added,
            is_binary: false,
            patch,
        });
    }
}

fn read_file_bounded(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.take(limit as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Parses unified diff text into structured [`DiffStreamHunk`]s with optional UTF-16 syntax runs.
pub fn parse_unified_diff_hunks(patch: &str, path: &str, highlight: bool) -> Vec<DiffStreamHunk> {
    let ext = syntax_extension_for_path(path);
    let mut hunks: Vec<DiffStreamHunk> = Vec::new();
    let mut current: Option<DiffStreamHunk> = None;

    for raw_line in patch.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(hunk_hdr) = parse_hunk_header(line) {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            let header_runs = highlight.then(|| highlight_line_utf16(line, &ext));
            current = Some(DiffStreamHunk {
                old_start: hunk_hdr.0,
                old_count: hunk_hdr.1,
                new_start: hunk_hdr.2,
                new_count: hunk_hdr.3,
                lines: vec![DiffStreamLine {
                    kind: DiffLineKind::Header,
                    content: line.to_owned(),
                    runs: header_runs,
                }],
            });
            continue;
        }
        let Some(ref mut hunk) = current else {
            continue;
        };
        if line.starts_with("\\ No newline at end of file") {
            continue;
        }
        let (kind, content) = if let Some(rest) = line.strip_prefix('+') {
            (DiffLineKind::Add, rest)
        } else if let Some(rest) = line.strip_prefix('-') {
            (DiffLineKind::Remove, rest)
        } else if let Some(rest) = line.strip_prefix(' ') {
            (DiffLineKind::Context, rest)
        } else {
            continue;
        };
        let runs = highlight.then(|| highlight_line_utf16(content, &ext));
        hunk.lines.push(DiffStreamLine {
            kind,
            content: content.to_owned(),
            runs,
        });
    }
    if let Some(h) = current {
        hunks.push(h);
    }
    hunks
}

fn parse_hunk_header(line: &str) -> Option<(u64, u64, u64, u64)> {
    let rest = line.strip_prefix("@@ -")?;
    let (ranges, _) = rest.split_once(" @@")?;
    let (old_s, new_s) = ranges.split_once(" +")?;
    let (old_start, old_count) = parse_range_pair(old_s)?;
    let (new_start, new_count) = parse_range_pair(new_s)?;
    Some((old_start, old_count, new_start, new_count))
}

fn parse_range_pair(s: &str) -> Option<(u64, u64)> {
    if let Some((a, b)) = s.split_once(',') {
        Some((a.parse().ok()?, b.parse().ok()?))
    } else {
        Some((s.parse().ok()?, 1))
    }
}

/// Generates syntax highlight runs for `line` whose lengths are measured strictly in
/// **UTF-16 code units** (matching `lyrel_protocol::binary::diff` validation).
///
/// Guarantees:
/// - Every run has `length >= 1`.
/// - The sum of all run lengths equals `line.encode_utf16().count() as u64`.
/// - Empty lines return an empty `Vec`.
pub fn highlight_line_utf16(line: &str, ext: &str) -> Vec<DiffRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let trimmed = line.trim_start();
    if trimmed.starts_with("@@ ") {
        return vec![DiffRun {
            style: DiffHighlightStyle::Meta,
            length: line.encode_utf16().count() as u64,
        }];
    }
    if matches!(ext, "md" | "markdown") && trimmed.starts_with('#') {
        return vec![DiffRun {
            style: DiffHighlightStyle::Heading,
            length: line.encode_utf16().count() as u64,
        }];
    }

    let bytes = line.as_bytes();
    let mut runs: Vec<DiffRun> = Vec::new();
    let mut idx = 0usize;

    let hash_comments = matches!(
        ext,
        "py" | "sh" | "bash" | "zsh" | "yml" | "yaml" | "toml" | "rb" | "conf"
    );
    let slash_comments = matches!(
        ext,
        "rs" | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "go"
            | "c"
            | "cc"
            | "cpp"
            | "h"
            | "hpp"
            | "java"
            | "kt"
            | "swift"
            | "css"
            | "jsonc"
    );

    while idx < bytes.len() {
        let b = bytes[idx];

        // Line comments consume the remainder of the line.
        if slash_comments && b == b'/' && bytes.get(idx + 1) == Some(&b'/') {
            push_run(&mut runs, DiffHighlightStyle::Comment, &line[idx..]);
            break;
        }
        if hash_comments && b == b'#' {
            push_run(&mut runs, DiffHighlightStyle::Comment, &line[idx..]);
            break;
        }

        // Quoted strings (respect backslash escapes and UTF-8 char boundaries).
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = idx;
            idx += 1;
            while idx < bytes.len() {
                if bytes[idx] == b'\\' {
                    idx += 1;
                    if idx < bytes.len()
                        && let Some(ch) = line[idx..].chars().next()
                    {
                        idx += ch.len_utf8();
                    }
                    continue;
                }
                if bytes[idx] == quote {
                    idx += 1;
                    break;
                }
                if let Some(ch) = line[idx..].chars().next() {
                    idx += ch.len_utf8();
                } else {
                    break;
                }
            }
            push_run(&mut runs, DiffHighlightStyle::String, &line[start..idx]);
            continue;
        }

        // Numeric literals.
        if b.is_ascii_digit() {
            let start = idx;
            while idx < bytes.len()
                && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_' || bytes[idx] == b'.')
            {
                idx += 1;
            }
            push_run(&mut runs, DiffHighlightStyle::Number, &line[start..idx]);
            continue;
        }

        // ASCII identifiers / keywords / literals / types / functions.
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = idx;
            while idx < bytes.len() && (bytes[idx].is_ascii_alphanumeric() || bytes[idx] == b'_') {
                idx += 1;
            }
            let word = &line[start..idx];
            let next_non_ws = line[idx..].bytes().find(|c| !c.is_ascii_whitespace());
            let style = if is_literal_word(word) {
                DiffHighlightStyle::Literal
            } else if is_keyword_word(word, ext) {
                DiffHighlightStyle::Keyword
            } else if next_non_ws == Some(b'(') {
                DiffHighlightStyle::Function
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                DiffHighlightStyle::Type
            } else {
                DiffHighlightStyle::Variable
            };
            push_run(&mut runs, style, word);
            continue;
        }

        // Operators and punctuation (single-byte ASCII).
        if b.is_ascii_punctuation() {
            let style = if matches!(
                b,
                b'=' | b'+'
                    | b'-'
                    | b'*'
                    | b'/'
                    | b'%'
                    | b'<'
                    | b'>'
                    | b'!'
                    | b'&'
                    | b'|'
                    | b'^'
                    | b'~'
                    | b'?'
            ) {
                DiffHighlightStyle::Operator
            } else {
                DiffHighlightStyle::Punctuation
            };
            push_run(&mut runs, style, &line[idx..idx + 1]);
            idx += 1;
            continue;
        }

        // Whitespace and ANY non-ASCII UTF-8 scalar (CJK, accented letters, BOM, emoji/surrogate pairs).
        let start = idx;
        while idx < bytes.len() {
            let cur = bytes[idx];
            if cur.is_ascii_alphanumeric() || cur == b'_' || cur.is_ascii_punctuation() {
                break;
            }
            if let Some(ch) = line[idx..].chars().next() {
                idx += ch.len_utf8();
            } else {
                idx = bytes.len();
                break;
            }
        }
        push_run(&mut runs, DiffHighlightStyle::None, &line[start..idx]);
    }

    runs
}

fn push_run(runs: &mut Vec<DiffRun>, style: DiffHighlightStyle, slice: &str) {
    let utf16_len = slice.encode_utf16().count() as u64;
    if utf16_len == 0 {
        return;
    }
    if let Some(last) = runs.last_mut()
        && last.style == style
    {
        last.length = last.length.saturating_add(utf16_len);
    } else {
        runs.push(DiffRun {
            style,
            length: utf16_len,
        });
    }
}

fn is_literal_word(word: &str) -> bool {
    matches!(
        word,
        "true"
            | "false"
            | "null"
            | "None"
            | "Some"
            | "True"
            | "False"
            | "undefined"
            | "nil"
            | "self"
            | "Self"
    )
}

fn is_keyword_word(word: &str, ext: &str) -> bool {
    match ext {
        "rs" => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "use"
                | "mod"
                | "async"
                | "await"
                | "return"
                | "if"
                | "else"
                | "match"
                | "for"
                | "while"
                | "loop"
                | "break"
                | "continue"
                | "where"
                | "const"
                | "static"
                | "type"
                | "ref"
                | "move"
                | "crate"
                | "super"
                | "as"
                | "in"
                | "unsafe"
                | "dyn"
                | "extern"
        ),
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => matches!(
            word,
            "function"
                | "const"
                | "let"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "async"
                | "await"
                | "class"
                | "extends"
                | "interface"
                | "type"
                | "new"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "typeof"
                | "void"
        ),
        "py" => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "while"
                | "break"
                | "continue"
                | "import"
                | "from"
                | "as"
                | "async"
                | "await"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "with"
                | "pass"
                | "lambda"
                | "and"
                | "or"
                | "not"
                | "in"
        ),
        "go" => matches!(
            word,
            "func"
                | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "default"
                | "go"
                | "defer"
                | "chan"
                | "select"
                | "map"
                | "break"
                | "continue"
        ),
        _ => matches!(
            word,
            "fn" | "func"
                | "function"
                | "def"
                | "let"
                | "const"
                | "var"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "import"
                | "export"
                | "struct"
                | "class"
                | "pub"
        ),
    }
}

/// Handles `diff.subscribe.request` with `owned_subscriptions` binding and binary `0x40`–`0x42` push.
#[allow(clippy::too_many_arguments)]
pub fn handle_diff_subscribe(
    req: DiffSubscribeRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let spec = match CompareSpec::from_diff_subscribe(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("diff.subscribe.request"),
                err.code,
                &err.message,
            );
            return;
        }
    };
    begin_and_spawn_diff_subscription(
        req_id,
        "diff.subscribe.request",
        "diff",
        spec,
        source_id,
        ownership,
        client_subscription_id,
        state,
        sender,
        true,
    );
}

/// Handles `subscribe_checkout_diff_request` with `owned_subscriptions` binding and binary `0x40`–`0x42` push.
#[allow(clippy::too_many_arguments)]
pub fn handle_subscribe_checkout_diff(
    req: CheckoutDiffRequest,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    client_subscription_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let requested_id = req.subscription_id.clone().or(client_subscription_id);
    let spec = match CompareSpec::from_checkout_diff(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("subscribe_checkout_diff_request"),
                err.code,
                &err.message,
            );
            return;
        }
    };
    begin_and_spawn_diff_subscription(
        req_id,
        "subscribe_checkout_diff_request",
        "checkout-diff",
        spec,
        source_id,
        ownership,
        requested_id,
        state,
        sender,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn begin_and_spawn_diff_subscription(
    request_id: String,
    wire_type: &'static str,
    family: &'static str,
    spec: CompareSpec,
    source_id: SourceId,
    ownership: SubscriptionOwnership,
    requested_id: Option<String>,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
    is_modern_diff_rpc: bool,
) {
    let Ok(ctx) = state
        .delivery
        .request_context(source_id, Some(request_id.clone()), None)
    else {
        return;
    };
    let _ = ownership;
    let Some(slot) = state.diff_service.allocate_slot(source_id) else {
        send_rpc_error_pub(
            sender,
            &request_id,
            Some(wire_type),
            "too_many_subscriptions",
            "maximum 256 concurrent diff subscriptions reached for this connection",
        );
        return;
    };

    let legacy_slot = format!("{family}:{slot}");
    let sub_id_cell: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let diff_for_stop = Arc::clone(&state.diff_service);
    let sub_id_for_stop = Arc::clone(&sub_id_cell);
    let sub_handle = match state.delivery.begin_subscription(
        &ctx,
        family,
        requested_id.as_deref(),
        Some(&legacy_slot),
        Arc::new(|| true),
        Arc::new(move || {
            if let Some(id) = sub_id_for_stop
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                diff_for_stop.unsubscribe(&id);
            }
        }),
    ) {
        Ok(h) => h,
        Err(err) => {
            let mut guard = state
                .diff_service
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            DiffService::release_slot_locked(&mut guard, source_id, slot);
            send_rpc_error_pub(
                sender,
                &request_id,
                Some(wire_type),
                "invalid_subscription_id",
                &err.to_string(),
            );
            return;
        }
    };

    let assigned_id = sub_handle.id().to_owned();
    let response_id = sub_handle.response_id().to_owned();
    *sub_id_cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(assigned_id.clone());

    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        match state
            .diff_service
            .subscribe(assigned_id.clone(), source_id, slot, spec, sender.clone())
            .await
        {
            Ok((compare_key, computed)) => {
                let payload = json!({
                    "requestId": request_id,
                    "subscriptionId": response_id,
                    "slot": slot,
                    "revision": computed.revision,
                    "compareKey": compare_key,
                    "baseSha": computed.base_sha,
                    "headSha": computed.head_sha,
                    "mergeBaseSha": computed.merge_base_sha,
                    "diffTooLarge": computed.diff_too_large,
                    "omitted": computed.omitted,
                    "entryCount": computed.entries.len(),
                    "cacheHits": computed.cache_hits,
                    "cacheMisses": computed.cache_misses,
                });
                if is_modern_diff_rpc {
                    send_session_json_pub(
                        &sender,
                        &CheckoutForgeOutbound::DiffSubscribeResponse { payload },
                    );
                } else {
                    send_session_json_pub(
                        &sender,
                        &CheckoutForgeOutbound::SubscribeCheckoutDiffResponse { payload },
                    );
                }
                state.diff_service.push_initial_snapshot(
                    &compare_key,
                    &assigned_id,
                    slot,
                    &computed,
                    &sender,
                );
            }
            Err(err) => {
                state.delivery.release_subscription(source_id, &assigned_id);
                send_rpc_error_pub(
                    &sender,
                    &request_id,
                    Some(wire_type),
                    err.code,
                    &err.message,
                );
            }
        }
    });
}

/// Handles `diff.unsubscribe.request` / `unsubscribe_checkout_diff_request` (no response frame).
pub fn handle_diff_unsubscribe(
    req: SubscriptionIdOnly,
    source_id: SourceId,
    state: &Arc<SharedDaemonState>,
) {
    let released = state
        .delivery
        .release_subscription(source_id, &req.subscription_id);
    if !released {
        state.diff_service.unsubscribe(&req.subscription_id);
    }
}

/// Handles `checkout.diff.get.request` (one-shot JSON snapshot).
pub fn handle_checkout_diff_get(
    req: CheckoutDiffRequest,
    state: &Arc<SharedDaemonState>,
    sender: &OutboundSender,
) {
    let req_id = req.request_id.clone();
    let spec = match CompareSpec::from_checkout_diff(&req, &state.file_guard) {
        Ok(s) => s,
        Err(err) => {
            let code = if err.code == CODE_PATH_FORBIDDEN {
                CODE_PATH_FORBIDDEN
            } else {
                err.code
            };
            send_rpc_error_pub(
                sender,
                &req_id,
                Some("checkout.diff.get.request"),
                code,
                &err.message,
            );
            return;
        }
    };
    let state = Arc::clone(state);
    let sender = sender.clone();
    tokio::spawn(async move {
        let res = tokio::task::spawn_blocking(move || state.diff_service.compute_once(&spec)).await;
        match res {
            Ok(Ok(computed)) => {
                let entries: Vec<Value> = computed
                    .entries
                    .iter()
                    .map(|e| {
                        json!({
                            "path": e.path,
                            "oldPath": e.old_path,
                            "change": match e.change {
                                DiffChange::Added => "added",
                                DiffChange::Modified => "modified",
                                DiffChange::Deleted => "deleted",
                                DiffChange::Renamed => "renamed",
                            },
                            "content": match e.content {
                                DiffContentKind::Text => "text",
                                DiffContentKind::Binary => "binary",
                            },
                            "additions": e.additions,
                            "deletions": e.deletions,
                            "body": e.body,
                        })
                    })
                    .collect();
                let files: Vec<Value> = computed
                    .bodies
                    .values()
                    .map(|b| {
                        let hunks: Vec<Value> = b
                            .hunks
                            .iter()
                            .map(|h| {
                                let lines: Vec<Value> = h
                                    .lines
                                    .iter()
                                    .map(|l| {
                                        json!({
                                            "kind": match l.kind {
                                                DiffLineKind::Context => "context",
                                                DiffLineKind::Add => "add",
                                                DiffLineKind::Remove => "remove",
                                                DiffLineKind::Header => "header",
                                            },
                                            "content": l.content,
                                            "runs": l.runs.as_ref().map(|rs| {
                                                rs.iter().map(|r| json!({ "style": r.style as u8, "length": r.length })).collect::<Vec<_>>()
                                            }),
                                        })
                                    })
                                    .collect();
                                json!({
                                    "oldStart": h.old_start,
                                    "oldCount": h.old_count,
                                    "newStart": h.new_start,
                                    "newCount": h.new_count,
                                    "lines": lines,
                                })
                            })
                            .collect();
                        json!({
                            "path": b.path,
                            "hunks": hunks,
                        })
                    })
                    .collect();
                send_session_json_pub(
                    &sender,
                    &CheckoutForgeOutbound::CheckoutDiffGetResponse {
                        payload: json!({
                            "requestId": req_id,
                            "revision": computed.revision,
                            "baseSha": computed.base_sha,
                            "headSha": computed.head_sha,
                            "mergeBaseSha": computed.merge_base_sha,
                            "diffTooLarge": computed.diff_too_large,
                            "omitted": computed.omitted,
                            "entries": entries,
                            "files": files,
                            "error": computed.error.as_ref().map(|e| json!({
                                "code": format!("{:?}", e.code),
                                "message": e.message,
                            })),
                        }),
                    },
                );
            }
            Ok(Err(err)) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.diff.get.request"),
                err.code,
                &err.message,
            ),
            Err(e) => send_rpc_error_pub(
                &sender,
                &req_id,
                Some("checkout.diff.get.request"),
                "internal_error",
                &e.to_string(),
            ),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_protocol::binary::diff::decode_diff_frame;

    #[test]
    fn windows_verbatim_and_backslash_paths_normalize_before_lookup() {
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\C:\Users\dev\repo\"),
            "C:/Users/dev/repo/"
        );
        assert_eq!(
            strip_windows_verbatim_prefix(r"\\?\UNC\server\share\repo"),
            "//server/share/repo"
        );
        assert_eq!(
            normalize_diff_rel_path(r".\src\components\App.tsx"),
            "src/components/App.tsx"
        );
        assert_eq!(
            normalize_diff_rel_path(r"\\?\src\lib.rs"),
            "src/lib.rs"
        );

        assert_eq!(
            syntax_extension_for_path(r"C:\repo.v1\src\App.TSX"),
            "tsx"
        );
        assert_eq!(
            syntax_extension_for_path(r"\\?\C:\repo.v1\packages.v2\README"),
            ""
        );
        assert_eq!(
            syntax_extension_for_path(r"crates\lyrel-daemon\src\diff_service.rs"),
            "rs"
        );
    }

    #[test]
    fn windows_diff_paths_receive_full_utf16_syntax_highlighting_and_binary_frames() {
        let patch = concat!(
            "@@ -1,2 +1,3 @@\n",
            " const base = 1;\n",
            "-const msg = \"old\";\n",
            "+const msg = \"🚀 你好\"; // ts comment\n",
            "+export { msg };\n",
        );
        let hunks = parse_unified_diff_hunks(patch, r"\\?\src\components\App.tsx", true);
        assert_eq!(hunks.len(), 1);
        let hunk = &hunks[0];
        assert_eq!(hunk.lines.len(), 5);

        for line in &hunk.lines {
            let runs = line.runs.as_ref().expect("highlight runs present");
            let total_utf16: u64 = runs.iter().map(|r| r.length).sum();
            assert_eq!(total_utf16, line.content.encode_utf16().count() as u64);
            assert!(runs.iter().all(|r| r.length >= 1));
        }

        let added_line = &hunk.lines[3];
        let added_runs = added_line.runs.as_ref().expect("added line runs");
        assert!(added_runs.iter().any(|r| r.style == DiffHighlightStyle::Keyword));
        assert!(added_runs.iter().any(|r| r.style == DiffHighlightStyle::String));
        assert!(added_runs.iter().any(|r| r.style == DiffHighlightStyle::Comment));

        // Verify 0x40..=0x42 binary framing preserves UTF-16 runs cleanly.
        let mut bodies = BTreeMap::new();
        bodies.insert(
            "src/components/App.tsx".to_owned(),
            DiffBody {
                path: "src/components/App.tsx".to_owned(),
                hunks: hunks.clone(),
            },
        );
        let computed = ComputedDiffRevision {
            revision: 1,
            base_sha: "aaa".to_owned(),
            head_sha: "WORKTREE".to_owned(),
            merge_base_sha: String::new(),
            entries: vec![DiffEntry {
                path: "src/components/App.tsx".to_owned(),
                old_path: None,
                change: DiffChange::Modified,
                content: DiffContentKind::Text,
                additions: 2,
                deletions: 1,
                body: true,
            }],
            bodies,
            omitted: Vec::new(),
            diff_too_large: false,
            changed_paths: BTreeSet::from(["src/components/App.tsx".to_owned()]),
            error: None,
            digest: "d1".to_owned(),
            cache_hits: 0,
            cache_misses: 1,
        };
        let frames = encode_revision_frames(1, 0, &computed, &DiffServiceConfig::default());
        assert_eq!(frames.len(), 3);
        assert!(matches!(decode_diff_frame(&frames[0]).unwrap(), DiffFrame::Begin(_)));
        assert!(matches!(decode_diff_frame(&frames[1]).unwrap(), DiffFrame::Bodies(_)));
        assert!(matches!(decode_diff_frame(&frames[2]).unwrap(), DiffFrame::End(_)));
    }
}
