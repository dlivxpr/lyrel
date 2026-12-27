//! `ProviderSnapshotManager`: `cacheKey` scoping, `contentHash` (SHA-256 strictly excluding
//! `fetchedAt`), `knownHashes` hash-ref transfer, ETag matching, and cancellable refresh.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::agent_types::{AgentProviderError, ProviderCatalog, ProviderClient};

/// Default timeout when refreshing a provider catalog snapshot.
pub const DEFAULT_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(10);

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

/// Computes the deterministic `cacheKey` for an optional working directory context.
pub fn snapshot_cache_key(cwd: Option<&str>) -> String {
    match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => format!("cwd:{dir}"),
        None => "global".to_owned(),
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

/// Manages cached provider catalogs with hash-reference transfer and cancellable refreshes.
pub struct ProviderSnapshotManager {
    providers: BTreeMap<String, Arc<dyn ProviderClient>>,
    cache: Mutex<HashMap<(String, String), ProviderSnapshotEntry>>,
    refresh_timeout: Duration,
}

impl ProviderSnapshotManager {
    pub fn new(providers: Vec<Arc<dyn ProviderClient>>) -> Self {
        let mut map = BTreeMap::new();
        for p in providers {
            map.insert(p.provider_id().to_owned(), p);
        }
        Self {
            providers: map,
            cache: Mutex::new(HashMap::new()),
            refresh_timeout: DEFAULT_SNAPSHOT_TIMEOUT,
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.refresh_timeout = timeout;
        self
    }

    /// Registers or replaces a provider adapter.
    pub fn register_provider(&mut self, provider: Arc<dyn ProviderClient>) {
        self.providers
            .insert(provider.provider_id().to_owned(), provider);
    }

    /// Looks up a registered provider adapter by ID.
    pub fn get_provider(&self, id: &str) -> Option<Arc<dyn ProviderClient>> {
        self.providers.get(id).cloned()
    }

    /// Returns all registered provider adapters.
    pub fn all_providers(&self) -> Vec<Arc<dyn ProviderClient>> {
        self.providers.values().cloned().collect()
    }

    /// Refreshes one provider's catalog with timeout and external cancellation support.
    pub async fn refresh_provider(
        &self,
        provider_id: &str,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderSnapshotEntry, AgentProviderError> {
        let provider = self
            .providers
            .get(provider_id)
            .cloned()
            .ok_or_else(|| AgentProviderError::Unavailable(provider_id.to_owned()))?;
        let cache_key = snapshot_cache_key(cwd);
        let child_cancel = cancel.child_token();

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
                }
            }
        };

        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert((provider_id.to_owned(), cache_key), entry.clone());
        Ok(entry)
    }

    /// Reads (or populates on cache miss) the combined provider snapshot, applying
    /// `if_none_match` ETag checks and `known_hashes` hash-reference transfer.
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
        let target_ids: Vec<String> = self
            .providers
            .keys()
            .filter(|id| {
                filter_providers
                    .map(|f| f.iter().any(|wanted| wanted == *id))
                    .unwrap_or(true)
            })
            .cloned()
            .collect();

        let mut full_entries = Vec::with_capacity(target_ids.len());
        for pid in target_ids {
            let cached = if force_refresh {
                None
            } else {
                self.cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&(pid.clone(), cache_key.clone()))
                    .cloned()
            };
            match cached {
                Some(entry) => full_entries.push(entry),
                None => {
                    let entry = self.refresh_provider(&pid, cwd, cancel.clone()).await?;
                    full_entries.push(entry);
                }
            }
        }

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
}
