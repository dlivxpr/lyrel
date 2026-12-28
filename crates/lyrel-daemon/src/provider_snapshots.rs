//! `ProviderSnapshotManager`: `cacheKey` scoping, `contentHash` (SHA-256 strictly excluding
//! `fetchedAt`), `knownHashes` hash-ref transfer, ETag matching, `stat`-only `binaryFingerprint`
//! invalidation, per-provider concurrency cap (`4`), `120s` total refresh timeout, atomic
//! `on_published` epoch commit, and tiered refresh (Direct `30min` staggered / ACP `on_demand`
//! with cross-restart disk cache).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::agent_types::{
    AgentProviderError, BinaryFingerprint, CatalogRefreshPolicy, ProviderCatalog, ProviderClient,
};
use crate::atomic_fs::{read_file_with_retry, write_json_atomic};

/// Default timeout when refreshing a single provider catalog snapshot (`75s`, kept under the
/// `120s` total refresh cap so Claude `model-discovery`'s `60s` clean-exit wait is not cancelled).
pub const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(75);

/// Default total timeout across a full multi-provider snapshot refresh (`120s`).
pub const DEFAULT_TOTAL_REFRESH_TIMEOUT: Duration = Duration::from_secs(120);

/// Hard limit on concurrent catalog probes for a single provider (`4`).
pub const MAX_CONCURRENT_PROBES_PER_PROVIDER: usize = 4;

/// Default staggered background refresh interval for Direct (`Background`) providers (`30min`).
pub const DIRECT_BACKGROUND_REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// Default stagger offset applied between Direct providers in the single background timer.
pub const DEFAULT_STAGGER_STEP: Duration = Duration::from_secs(2);

/// Callback invoked atomically when a snapshot entry wins commit and is published.
pub type OnPublishedCallback = Arc<dyn Fn(&ProviderSnapshotEntry) + Send + Sync>;

/// One cached provider snapshot entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSnapshotEntry {
    pub provider: String,
    pub cache_key: String,
    /// SHA-256 hex digest computed strictly over the catalog payload (excluding `fetchedAt`).
    pub content_hash: String,
    pub fetched_at: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog: Option<ProviderCatalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// True when the response omits `catalog` because the client already holds `content_hash`.
    #[serde(default)]
    pub ref_only: bool,
    /// Metadata-only (`stat`) binary fingerprint observed when this entry was fetched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_fingerprint: Option<BinaryFingerprint>,
}

/// Combined snapshot payload returned by `get_providers_snapshot_request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProvidersSnapshotResponse {
    pub cache_key: String,
    pub etag: String,
    pub not_modified: bool,
    pub entries: Vec<ProviderSnapshotEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotDiskCacheFile {
    entries: Vec<ProviderSnapshotEntry>,
}

#[derive(Default)]
struct CacheState {
    entries: HashMap<(String, String), ProviderSnapshotEntry>,
    next_epoch: HashMap<(String, String), u64>,
    committed_epoch: HashMap<(String, String), u64>,
}

/// Computes the deterministic `cacheKey` for an optional working directory context.
pub fn snapshot_cache_key(cwd: Option<&str>) -> String {
    match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => format!("cwd:{dir}"),
        None => "global".to_owned(),
    }
}

/// Computes the deterministic `cacheKey` scoped by a provider's optional custom cache key.
pub fn snapshot_cache_key_for_provider(provider: &dyn ProviderClient, cwd: Option<&str>) -> String {
    let base = snapshot_cache_key(cwd);
    match provider
        .custom_cache_key()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(custom) => format!("{base}|key:{custom}"),
        None => base,
    }
}

/// Computes the SHA-256 `contentHash` over a catalog payload strictly **excluding** `fetchedAt`.
pub fn compute_catalog_content_hash(catalog: &ProviderCatalog) -> String {
    // Canonical serialization of catalog fields (fetchedAt is never part of ProviderCatalog).
    let canonical = serde_json::to_vec(catalog).unwrap_or_default();
    let digest = Sha256::digest(&canonical);
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn compute_combined_etag(entries: &[ProviderSnapshotEntry]) -> String {
    let mut hasher = Sha256::new();
    for entry in entries {
        hasher.update(entry.provider.as_bytes());
        hasher.update(b":");
        hasher.update(entry.content_hash.as_bytes());
        hasher.update(b"\n");
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Manages cached provider catalogs with `stat`-only fingerprint invalidation, per-provider
/// concurrency limits, atomic epoch publication, hash-reference transfer, and tiered refresh.
pub struct ProviderSnapshotManager {
    providers: RwLock<BTreeMap<String, Arc<dyn ProviderClient>>>,
    semaphores: Mutex<HashMap<String, Arc<Semaphore>>>,
    cache: Mutex<CacheState>,
    refresh_timeout: Duration,
    total_refresh_timeout: Duration,
    background_interval: Duration,
    stagger_step: Duration,
    disk_cache_path: Option<PathBuf>,
    on_published: RwLock<Option<OnPublishedCallback>>,
}

impl ProviderSnapshotManager {
    pub fn new(providers: Vec<Arc<dyn ProviderClient>>) -> Self {
        let mut map = BTreeMap::new();
        for p in providers {
            map.insert(p.provider_id().to_owned(), p);
        }
        Self {
            providers: RwLock::new(map),
            semaphores: Mutex::new(HashMap::new()),
            cache: Mutex::new(CacheState::default()),
            refresh_timeout: DEFAULT_SNAPSHOT_TIMEOUT,
            total_refresh_timeout: DEFAULT_TOTAL_REFRESH_TIMEOUT,
            background_interval: DIRECT_BACKGROUND_REFRESH_INTERVAL,
            stagger_step: DEFAULT_STAGGER_STEP,
            disk_cache_path: None,
            on_published: RwLock::new(None),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.refresh_timeout = timeout;
        self
    }

    pub fn with_total_timeout(mut self, timeout: Duration) -> Self {
        self.total_refresh_timeout = timeout;
        self
    }

    pub fn with_background_schedule(mut self, interval: Duration, stagger_step: Duration) -> Self {
        self.background_interval = interval;
        self.stagger_step = stagger_step;
        self
    }

    /// Configures a persistent disk cache file (loaded immediately if readable) used primarily
    /// for cross-restart `OnDemand` (ACP) provider snapshots.
    pub fn with_disk_cache(mut self, path: PathBuf) -> Self {
        self.disk_cache_path = Some(path);
        self.load_disk_cache();
        self
    }

    /// Installs an atomic publication callback invoked only when a refresh wins commit.
    pub fn set_on_published(&self, callback: OnPublishedCallback) {
        *self.on_published.write().unwrap_or_else(|e| e.into_inner()) = Some(callback);
    }

    /// Returns the configured disk cache path, if any.
    pub fn disk_cache_path(&self) -> Option<&Path> {
        self.disk_cache_path.as_deref()
    }

    /// Registers or replaces a provider adapter (mutable builder convenience).
    pub fn register_provider(&mut self, provider: Arc<dyn ProviderClient>) {
        self.upsert_provider(provider);
    }

    /// Dynamically registers or replaces a provider adapter at runtime.
    pub fn upsert_provider(&self, provider: Arc<dyn ProviderClient>) {
        let id = provider.provider_id().to_owned();
        self.providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), provider);
        // Clear cached snapshots for this provider ID so changed configs/parents re-evaluate.
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.retain(|(pid, _), _| pid != &id);
    }

    /// Dynamically removes a provider adapter and all of its cached snapshots.
    pub fn remove_provider(&self, provider_id: &str) -> bool {
        let removed = self
            .providers
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id)
            .is_some();
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.entries.retain(|(pid, _), _| pid != provider_id);
        cache.next_epoch.retain(|(pid, _), _| pid != provider_id);
        cache
            .committed_epoch
            .retain(|(pid, _), _| pid != provider_id);
        drop(cache);
        self.semaphores
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(provider_id);
        removed
    }

    /// Looks up a registered provider adapter by ID.
    pub fn get_provider(&self, id: &str) -> Option<Arc<dyn ProviderClient>> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .cloned()
    }

    /// Returns all registered provider adapters in deterministic ID order.
    pub fn all_providers(&self) -> Vec<Arc<dyn ProviderClient>> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect()
    }

    /// Loads persisted snapshots from disk cache without spawning any provider processes.
    pub fn load_disk_cache(&self) -> usize {
        let Some(ref path) = self.disk_cache_path else {
            return 0;
        };
        if !path.exists() {
            return 0;
        }
        let Ok(bytes) = read_file_with_retry(path) else {
            return 0;
        };
        let Ok(parsed) = serde_json::from_slice::<SnapshotDiskCacheFile>(&bytes) else {
            return 0;
        };
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut loaded = 0usize;
        for entry in parsed.entries {
            let key = (entry.provider.clone(), entry.cache_key.clone());
            guard.entries.insert(key, entry);
            loaded += 1;
        }
        loaded
    }

    /// Persists all cached snapshot entries atomically to `disk_cache_path`.
    pub fn persist_disk_cache(&self) {
        let Some(ref path) = self.disk_cache_path else {
            return;
        };
        let entries: Vec<ProviderSnapshotEntry> = {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let mut v: Vec<_> = guard.entries.values().cloned().collect();
            v.sort_by(|a, b| (&a.provider, &a.cache_key).cmp(&(&b.provider, &b.cache_key)));
            v
        };
        let _ = write_json_atomic(path, &SnapshotDiskCacheFile { entries });
    }

    /// Checks whether a cached entry is still valid strictly via `stat`-only `binaryFingerprint`.
    /// Never spawns any process.
    fn get_valid_cached_entry(
        &self,
        provider: &Arc<dyn ProviderClient>,
        cache_key: &str,
    ) -> Option<ProviderSnapshotEntry> {
        let pid = provider.provider_id();
        let cached = self
            .cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .get(&(pid.to_owned(), cache_key.to_owned()))
            .cloned()?;
        let current_fp = provider.binary_fingerprint();
        if current_fp != cached.binary_fingerprint {
            // Binary metadata changed on disk: invalidate without spawning anything.
            return None;
        }
        Some(cached)
    }

    /// Returns a valid cached snapshot entry when present. On cache miss, avoids spawning cold
    /// `OnDemand` providers (returning a lightweight stat-only placeholder instead), while
    /// refreshing `Background` providers normally.
    pub async fn get_cached_or_refresh_provider(
        &self,
        provider_id: &str,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderSnapshotEntry, AgentProviderError> {
        let provider = self
            .get_provider(provider_id)
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), cwd);
        if let Some(cached) = self.get_valid_cached_entry(&provider, &cache_key) {
            return Ok(cached);
        }
        if provider.catalog_refresh() == CatalogRefreshPolicy::OnDemand {
            let pid = provider.provider_id().to_owned();
            let placeholder_hash = {
                let digest = Sha256::digest(format!("on_demand:{pid}").as_bytes());
                let mut hex = String::with_capacity(digest.len() * 2);
                for b in digest {
                    use std::fmt::Write;
                    let _ = write!(&mut hex, "{b:02x}");
                }
                hex
            };
            return Ok(ProviderSnapshotEntry {
                provider: pid,
                cache_key,
                content_hash: placeholder_hash,
                fetched_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                available: false,
                catalog: None,
                error: None,
                ref_only: false,
                binary_fingerprint: provider.binary_fingerprint(),
            });
        }
        self.refresh_provider(provider_id, cwd, cancel).await
    }

    /// Refreshes one provider's catalog respecting per-provider concurrency (`4`), timeout,
    /// external cancellation, and atomic epoch commit (preventing stale overwrites).
    pub async fn refresh_provider(
        &self,
        provider_id: &str,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderSnapshotEntry, AgentProviderError> {
        let provider = self
            .get_provider(provider_id)
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), cwd);
        let key = (provider_id.to_owned(), cache_key.clone());

        // Assign monotonic epoch BEFORE invoking the provider probe so late responses lose.
        let started_epoch = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let next = guard.next_epoch.entry(key.clone()).or_insert(0);
            *next += 1;
            *next
        };

        let sem = self.provider_semaphore(provider_id);
        let _permit = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
            p = sem.acquire_owned() => p.map_err(|_| AgentProviderError::Cancelled)?,
        };

        let child_cancel = cancel.child_token();
        let observed_fp = provider.binary_fingerprint();
        let catalog_res = tokio::select! {
            biased;
            _ = child_cancel.cancelled() => Err(AgentProviderError::Cancelled),
            _ = tokio::time::sleep(self.refresh_timeout) => {
                child_cancel.cancel();
                Err(AgentProviderError::Other {
                    code: "provider_snapshot_timeout",
                    message: format!("Provider '{provider_id}' catalog fetch timed out"),
                })
            }
            res = provider.fetch_catalog(cwd, child_cancel.clone()) => res,
        };

        let fetched_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let entry = match catalog_res {
            Ok(catalog) => {
                let content_hash = compute_catalog_content_hash(&catalog);
                ProviderSnapshotEntry {
                    provider: provider_id.to_owned(),
                    cache_key: cache_key.clone(),
                    content_hash,
                    fetched_at,
                    available: catalog.available,
                    catalog: Some(catalog),
                    error: None,
                    ref_only: false,
                    binary_fingerprint: observed_fp,
                }
            }
            Err(err) => {
                if matches!(err, AgentProviderError::Cancelled) {
                    return Err(err);
                }
                let error_hash = {
                    let digest = Sha256::digest(err.to_string().as_bytes());
                    let mut hex = String::with_capacity(digest.len() * 2);
                    for b in digest {
                        use std::fmt::Write;
                        let _ = write!(&mut hex, "{b:02x}");
                    }
                    hex
                };
                ProviderSnapshotEntry {
                    provider: provider_id.to_owned(),
                    cache_key: cache_key.clone(),
                    content_hash: error_hash,
                    fetched_at,
                    available: false,
                    catalog: None,
                    error: Some(err.to_string()),
                    ref_only: false,
                    binary_fingerprint: observed_fp,
                }
            }
        };

        // Atomic epoch-guarded commit: never let a stale slower refresh overwrite a newer one.
        let (committed, winning_entry) = {
            let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            let committed_epoch = guard.committed_epoch.get(&key).copied().unwrap_or(0);
            if started_epoch < committed_epoch {
                let latest = guard.entries.get(&key).cloned().unwrap_or(entry);
                (false, latest)
            } else {
                guard.committed_epoch.insert(key.clone(), started_epoch);
                guard.entries.insert(key, entry.clone());
                (true, entry)
            }
        };

        if committed {
            if provider.catalog_refresh() == CatalogRefreshPolicy::OnDemand {
                self.persist_disk_cache();
            }
            let cb = self
                .on_published
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(callback) = cb {
                callback(&winning_entry);
            }
        }

        Ok(winning_entry)
    }

    /// Reads (or populates on cache miss / `stat`-only fingerprint change) the combined provider
    /// snapshot, enforcing `total_refresh_timeout` (`120s`), `if_none_match` ETag checks, and
    /// `known_hashes` hash-reference transfer.
    pub async fn get_snapshot(
        &self,
        cwd: Option<&str>,
        if_none_match: Option<&str>,
        known_hashes: &[String],
        filter_providers: Option<&[String]>,
        force_refresh: bool,
        cancel: CancellationToken,
    ) -> Result<ProvidersSnapshotResponse, AgentProviderError> {
        let cache_key = snapshot_cache_key(cwd);
        let known: HashSet<&str> = known_hashes.iter().map(String::as_str).collect();
        let target_providers: Vec<Arc<dyn ProviderClient>> = self
            .all_providers()
            .into_iter()
            .filter(|p| {
                filter_providers
                    .map(|f| f.iter().any(|wanted| wanted == p.provider_id()))
                    .unwrap_or(true)
            })
            .collect();

        let refresh_cancel = cancel.child_token();
        let full_entries = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                refresh_cancel.cancel();
                return Err(AgentProviderError::Cancelled);
            }
            _ = tokio::time::sleep(self.total_refresh_timeout) => {
                refresh_cancel.cancel();
                return Err(AgentProviderError::Other {
                    code: "provider_snapshot_total_timeout",
                    message: "Total provider snapshot refresh timed out".to_owned(),
                });
            }
            res = async {
                let futs = target_providers.into_iter().map(|provider| {
                    let refresh_cancel = refresh_cancel.clone();
                    async move {
                        let entry_cache_key =
                            snapshot_cache_key_for_provider(provider.as_ref(), cwd);
                        let cached = if force_refresh {
                            None
                        } else {
                            self.get_valid_cached_entry(&provider, &entry_cache_key)
                        };
                        match cached {
                            Some(entry) => Ok(entry),
                            None => {
                                // Strictly honor `CatalogRefreshPolicy::OnDemand`: on a cold global
                                // `get_snapshot(..., force_refresh: false)` without an explicit
                                // provider filter, return a lightweight stat-only placeholder
                                // instead of spawning external ACP CLI processes.
                                if !force_refresh
                                    && filter_providers.is_none()
                                    && provider.catalog_refresh() == CatalogRefreshPolicy::OnDemand
                                {
                                    let pid = provider.provider_id().to_owned();
                                    let placeholder_hash = {
                                        let digest =
                                            Sha256::digest(format!("on_demand:{pid}").as_bytes());
                                        let mut hex = String::with_capacity(digest.len() * 2);
                                        for b in digest {
                                            use std::fmt::Write;
                                            let _ = write!(&mut hex, "{b:02x}");
                                        }
                                        hex
                                    };
                                    Ok(ProviderSnapshotEntry {
                                        provider: pid,
                                        cache_key: entry_cache_key,
                                        content_hash: placeholder_hash,
                                        fetched_at: Utc::now()
                                            .to_rfc3339_opts(SecondsFormat::Millis, true),
                                        available: false,
                                        catalog: None,
                                        error: None,
                                        ref_only: false,
                                        binary_fingerprint: provider.binary_fingerprint(),
                                    })
                                } else {
                                    self.refresh_provider(
                                        provider.provider_id(),
                                        cwd,
                                        refresh_cancel,
                                    )
                                    .await
                                }
                            }
                        }
                    }
                });
                let results = futures_util::future::join_all(futs).await;
                results.into_iter().collect::<Result<Vec<_>, _>>()
            } => res?,
        };

        let etag = compute_combined_etag(&full_entries);
        if if_none_match == Some(etag.as_str()) {
            return Ok(ProvidersSnapshotResponse {
                cache_key,
                etag,
                not_modified: true,
                entries: Vec::new(),
            });
        }

        let entries = full_entries
            .into_iter()
            .map(|mut e| {
                if e.catalog.is_some() && known.contains(e.content_hash.as_str()) {
                    e.catalog = None;
                    e.ref_only = true;
                }
                e
            })
            .collect();

        Ok(ProvidersSnapshotResponse {
            cache_key,
            etag,
            not_modified: false,
            entries,
        })
    }

    /// Performs one staggered background tick covering ONLY `CatalogRefreshPolicy::Background`
    /// providers with `force: false` (never wakes `OnDemand` / ACP providers).
    pub async fn run_background_refresh_tick(&self, cancel: CancellationToken) -> Vec<String> {
        let bg_providers: Vec<Arc<dyn ProviderClient>> = self
            .all_providers()
            .into_iter()
            .filter(|p| p.catalog_refresh() == CatalogRefreshPolicy::Background)
            .collect();

        let mut checked = Vec::with_capacity(bg_providers.len());
        for (idx, provider) in bg_providers.into_iter().enumerate() {
            if idx > 0 && !self.stagger_step.is_zero() {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(self.stagger_step) => {}
                }
            }
            if cancel.is_cancelled() {
                break;
            }
            let pid = provider.provider_id().to_owned();
            // Always force: false so valid cached entries (unchanged stat fingerprint) are kept.
            let cache_key = snapshot_cache_key_for_provider(provider.as_ref(), None);
            if self.get_valid_cached_entry(&provider, &cache_key).is_none() {
                let _ = self.refresh_provider(&pid, None, cancel.clone()).await;
            }
            checked.push(pid);
        }
        checked
    }

    /// Starts the single staggered background timer task for Direct (`Background`) providers.
    pub fn start_background_refresh_loop(
        self: &Arc<Self>,
        cancel: CancellationToken,
    ) -> JoinHandle<()> {
        let this = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => break,
                    _ = tokio::time::sleep(this.background_interval) => {
                        let _ = this.run_background_refresh_tick(cancel.clone()).await;
                    }
                }
            }
        })
    }

    fn provider_semaphore(&self, provider_id: &str) -> Arc<Semaphore> {
        let mut guard = self.semaphores.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .entry(provider_id.to_owned())
            .or_insert_with(|| Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES_PER_PROVIDER)))
            .clone()
    }
}
