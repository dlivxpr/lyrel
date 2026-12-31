//! Streaming [`UsageService`] orchestrating read-only **Usage sources**, **Check usage** gating,
//! backoff grace (`TRANSIENT_BACKOFF_GRACE_MS = 30m`), and `status.usage_report_changed` events.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsage, UsageAccount, UsageEntryReport, UsageLastSuccessful,
    UsageLoginError, UsageProviderInstanceRef, UsageRefresh, UsageRefreshDeferred, UsageReport,
    UsageReportEntry,
};
use tokio::sync::broadcast;
use tokio::task::JoinSet;

use crate::daemon_config::DaemonConfigStore;
use crate::plugins::usage_sources::{DynamicUsageSource, DynamicUsageSourceProvider};
use crate::provider_instances::ProviderInstanceStore;
use crate::proxy::ProxyConfig;
use crate::usage::http::UsageHttpClient;
use crate::usage::sources::default_all_sources;
use crate::usage::{
    RateLimitTracker, UsageAccountRef, UsageDiscoveryScope, UsageFetchContext, UsageProfileCache,
    UsageSource, compose_report_id, format_iso_ms, parse_iso_ms,
};

/// Grace window (`30 min`) during which a rate-limited source keeps serving `lastSuccessful`
/// annotated with `refreshDeferred` before promoting to `error`.
pub const TRANSIENT_BACKOFF_GRACE_MS: i64 = 30 * 60_000;

/// Options for [`UsageService::list_reports`].
#[derive(Debug, Clone, Default)]
pub struct ListReportsOptions {
    /// Optional agent ID whose provider/instance narrows the returned reports.
    pub agent_id: Option<String>,
    /// Optional subset of **Report IDs** to include.
    pub report_ids: Option<Vec<String>>,
    /// Bypass manual-source `not_fetched` deferral and backoff timers.
    pub force_refresh: bool,
}

/// Callback mapping an `agent_id` to its owning `provider` identifier.
pub type AgentProviderLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Factory returning the [`UsageDiscoveryScope`] for each discovery pass.
pub type ScopeProvider = Arc<dyn Fn() -> UsageDiscoveryScope + Send + Sync>;

#[derive(Debug, Clone)]
struct CachedReport {
    entry: UsageReportEntry,
    last_successful_ms: Option<i64>,
    last_successful: Option<UsageLastSuccessful>,
}

/// Central daemon service managing registered **Usage sources**, caching, backoff, and streaming.
pub struct UsageService {
    sources: Vec<Arc<dyn UsageSource>>,
    dynamic_sources: Mutex<Option<Arc<dyn DynamicUsageSourceProvider>>>,
    http: UsageHttpClient,
    config: Arc<DaemonConfigStore>,
    provider_instances: Option<Arc<ProviderInstanceStore>>,
    agent_lookup: Mutex<Option<AgentProviderLookup>>,
    scope_provider: ScopeProvider,
    profile_cache: Arc<UsageProfileCache>,
    rate_limiter: Arc<RateLimitTracker>,
    cache: Mutex<HashMap<String, CachedReport>>,
    updates_tx: broadcast::Sender<UsageReportEntry>,
}

impl UsageService {
    /// Creates a production [`UsageService`] pre-loaded with all 14 built-in sources
    /// (11 standalone + 3 provider-embedded).
    pub fn new(
        config: Arc<DaemonConfigStore>,
        provider_instances: Option<Arc<ProviderInstanceStore>>,
        proxy: ProxyConfig,
    ) -> Self {
        Self::with_options(
            default_all_sources(),
            config,
            provider_instances,
            UsageHttpClient::new(proxy),
            Arc::new(UsageDiscoveryScope::from_process),
            Arc::new(RateLimitTracker::new()),
        )
    }

    /// Creates a customizable [`UsageService`] (used by tests and Ticket 07 source registration).
    pub fn with_options(
        sources: Vec<Arc<dyn UsageSource>>,
        config: Arc<DaemonConfigStore>,
        provider_instances: Option<Arc<ProviderInstanceStore>>,
        http: UsageHttpClient,
        scope_provider: ScopeProvider,
        rate_limiter: Arc<RateLimitTracker>,
    ) -> Self {
        let (updates_tx, _) = broadcast::channel(128);
        Self {
            sources,
            dynamic_sources: Mutex::new(None),
            http,
            config,
            provider_instances,
            agent_lookup: Mutex::new(None),
            scope_provider,
            profile_cache: Arc::new(UsageProfileCache::new()),
            rate_limiter,
            cache: Mutex::new(HashMap::new()),
            updates_tx,
        }
    }

    /// Attaches an optional callback resolving `agent_id` -> `provider` for filtered queries.
    pub fn set_agent_provider_lookup(&self, lookup: AgentProviderLookup) {
        *self.agent_lookup.lock().unwrap_or_else(|e| e.into_inner()) = Some(lookup);
    }

    /// Attaches a dynamic read-only **Usage source** provider (e.g. plugin-registered sources).
    ///
    /// Queried exclusively when host **Check usage** is enabled (`usage.enabled = true`).
    pub fn set_dynamic_source_provider(&self, provider: Arc<dyn DynamicUsageSourceProvider>) {
        *self
            .dynamic_sources
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(provider);
    }

    /// Registers an additional [`UsageSource`] (e.g. Ticket 07 standalone/embedded sources).
    pub fn register_source(&mut self, source: Arc<dyn UsageSource>) {
        self.sources.push(source);
    }

    /// Returns the IDs of all registered **Usage sources**.
    pub fn source_ids(&self) -> Vec<&'static str> {
        self.sources.iter().map(|s| s.id()).collect()
    }

    /// Returns the current host-wide **Check usage** setting (`true` unless explicitly `false`).
    pub fn is_enabled(&self) -> bool {
        self.config.usage_enabled()
    }

    /// Returns the proxy-routed HTTP client bound to this service.
    pub fn http_client(&self) -> &UsageHttpClient {
        &self.http
    }

    /// Subscribes to live [`UsageReportEntry`] updates emitted as `status.usage_report_changed`.
    pub fn subscribe(&self) -> broadcast::Receiver<UsageReportEntry> {
        self.updates_tx.subscribe()
    }

    /// Called whenever daemon configuration changes (e.g. `set_daemon_config_request`).
    /// When **Check usage** is disabled, clears cached transient entries to stop stale exposure.
    pub fn notify_config_changed(&self) {
        if !self.is_enabled() {
            let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.clear();
        }
    }

    /// Publishes an updated report entry directly into the cache and broadcast channel.
    pub fn publish_entry(&self, entry: UsageReportEntry) {
        let now_ms = parse_iso_ms(&entry.fetched_at).unwrap_or_else(crate::usage::now_epoch_ms);
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let (last_successful_ms, last_successful) = match &entry.report {
            UsageEntryReport::Available(avail) => (
                Some(now_ms),
                Some(UsageLastSuccessful {
                    fetched_at: entry.fetched_at.clone(),
                    report: avail.clone(),
                }),
            ),
            _ => cache
                .get(&entry.id)
                .map(|c| (c.last_successful_ms, c.last_successful.clone()))
                .unwrap_or((None, None)),
        };
        cache.insert(
            entry.id.clone(),
            CachedReport {
                entry: entry.clone(),
                last_successful_ms,
                last_successful,
            },
        );
        drop(cache);
        let _ = self.updates_tx.send(entry);
    }

    /// Discovers accounts across enabled sources and runs fetches concurrently, invoking `on_update`
    /// as soon as each report completes (fast sources never wait for slow sources).
    pub async fn list_reports<F>(
        &self,
        options: ListReportsOptions,
        mut on_update: F,
    ) -> Result<(), String>
    where
        F: FnMut(UsageReportEntry),
    {
        if !self.is_enabled() {
            return Ok(());
        }

        let scope = (self.scope_provider)();
        let now_ms = scope.now_ms();
        let report_filter: Option<HashSet<String>> = options
            .report_ids
            .as_ref()
            .filter(|ids| !ids.is_empty())
            .map(|ids| ids.iter().cloned().collect());

        let agent_provider = options.agent_id.as_deref().and_then(|agent_id| {
            let guard = self.agent_lookup.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().and_then(|f| f(agent_id))
        });
        if options.agent_id.is_some() && agent_provider.is_none() {
            return Ok(());
        }

        let instances = self.load_provider_instances();
        let agent_base_provider = agent_provider.as_deref().map(|prov| {
            instances
                .iter()
                .find(|i| i.instance_id == prov)
                .map(|i| i.extends.as_str())
                .unwrap_or(prov)
        });

        let ctx = UsageFetchContext {
            http: self.http.clone(),
            now_ms,
            endpoint_overrides: scope.endpoint_overrides.clone(),
            cli_overrides: scope.cli_overrides.clone(),
            path_env: scope.path_env.clone(),
            profile_cache: Arc::clone(&self.profile_cache),
            rate_limiter: Arc::clone(&self.rate_limiter),
        };

        let mut join_set = JoinSet::new();

        for source in &self.sources {
            if let Some(target_base) = agent_base_provider
                && !source_matches_provider(source.as_ref(), target_base)
            {
                continue;
            }

            let discovery = source.discover_async(&scope, &ctx).await;
            let login_errors: Option<Vec<UsageLoginError>> = (!discovery.login_errors.is_empty())
                .then(|| {
                    discovery
                        .login_errors
                        .into_iter()
                        .map(|e| UsageLoginError {
                            harness: e.harness,
                            report: e.report,
                        })
                        .collect()
                });

            let linked_instances = find_linked_instances(source.as_ref(), &instances);
            let linked_instances_opt = (!linked_instances.is_empty()).then_some(linked_instances);

            for account in discovery.accounts {
                let report_id = compose_report_id(source.id(), &account.account_key);
                if let Some(filter) = &report_filter
                    && !filter.contains(&report_id)
                {
                    continue;
                }

                let cached = self
                    .cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&report_id)
                    .cloned();

                // Manual refresh sources stay `not_fetched` until explicitly force-refreshed,
                // skipping backoff timers.
                if source.refresh_policy() == UsageRefresh::Manual && !options.force_refresh {
                    let entry = match cached {
                        Some(prev) => prev.entry,
                        None => UsageReportEntry {
                            id: report_id,
                            account: UsageAccount {
                                label: account.label.clone(),
                            },
                            fetched_at: format_iso_ms(now_ms),
                            source_id: source.id().to_owned(),
                            source_label: source.label().to_owned(),
                            icon: Some(source.icon().to_owned()),
                            default_enabled: Some(source.default_enabled()),
                            provider_instances: linked_instances_opt.clone(),
                            refresh: Some(UsageRefresh::Manual),
                            report: UsageEntryReport::NotFetched,
                            successful_at: None,
                            refresh_deferred: None,
                            last_successful: None,
                            login_errors: login_errors.clone(),
                        },
                    };
                    self.store_and_emit(&entry, now_ms, false);
                    on_update(entry);
                    continue;
                }

                // Check active per-locator rate-limit backoff (unless force-refreshed? Honor
                // active backoff unless no cached value or manual source; match Paseo where
                // scheduled retryAt defers refresh inside grace window).
                if let Some(retry_at_ms) = self
                    .rate_limiter
                    .active_retry_at(&account.locator_key, now_ms)
                {
                    let meta = UsageEntryMeta {
                        source_id: source.id(),
                        source_label: source.label(),
                        icon: source.icon(),
                        default_enabled: source.default_enabled(),
                        refresh_policy: source.refresh_policy(),
                        account: &account,
                        report_id: &report_id,
                        now_ms,
                        cached: cached.as_ref(),
                        provider_instances: linked_instances_opt.clone(),
                        login_errors: login_errors.clone(),
                    };
                    let entry = self.build_backoff_entry(
                        meta,
                        retry_at_ms,
                        "Rate limited.".to_owned(),
                        "rate_limited".to_owned(),
                    );
                    self.store_and_emit(&entry, now_ms, true);
                    on_update(entry);
                    continue;
                }

                let src = Arc::clone(source);
                let fetch_ctx = ctx.clone();
                let inst_opt = linked_instances_opt.clone();
                let login_errs = login_errors.clone();
                let config_ref = Arc::clone(&self.config);
                let rate_limiter = Arc::clone(&self.rate_limiter);
                join_set.spawn(async move {
                    // Double-check Check usage right before network I/O.
                    if !config_ref.usage_enabled() {
                        return None;
                    }
                    let raw = src.fetch(&account, &fetch_ctx).await;
                    let entry = finalize_entry(
                        UsageEntryMeta {
                            source_id: src.id(),
                            source_label: src.label(),
                            icon: src.icon(),
                            default_enabled: src.default_enabled(),
                            refresh_policy: src.refresh_policy(),
                            account: &account,
                            report_id: &report_id,
                            now_ms,
                            cached: cached.as_ref(),
                            provider_instances: inst_opt,
                            login_errors: login_errs,
                        },
                        raw,
                        &rate_limiter,
                    );
                    Some((entry, now_ms))
                });
            }
        }

        // Dynamic plugin-registered read-only usage sources (strictly gated by Check usage,
        // never triggering lifecycle hooks).
        let dynamic_snapshot: Vec<Arc<dyn DynamicUsageSource>> = {
            let guard = self
                .dynamic_sources
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .map(|provider| provider.sources())
                .unwrap_or_default()
        };
        for source in dynamic_snapshot {
            if !self.is_enabled() {
                join_set.abort_all();
                return Ok(());
            }
            if let Some(target_base) = agent_base_provider
                && !source.id().eq_ignore_ascii_case(target_base)
            {
                continue;
            }
            let discovery = source.discover(&scope).await;
            let login_errors: Option<Vec<UsageLoginError>> = (!discovery.login_errors.is_empty())
                .then(|| {
                    discovery
                        .login_errors
                        .into_iter()
                        .map(|e| UsageLoginError {
                            harness: e.harness,
                            report: e.report,
                        })
                        .collect()
                });
            for account in discovery.accounts {
                let report_id = compose_report_id(source.id(), &account.account_key);
                if let Some(filter) = &report_filter
                    && !filter.contains(&report_id)
                {
                    continue;
                }
                let cached = self
                    .cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&report_id)
                    .cloned();
                if source.refresh_policy() == UsageRefresh::Manual && !options.force_refresh {
                    let entry = match cached {
                        Some(prev) => prev.entry,
                        None => UsageReportEntry {
                            id: report_id,
                            account: UsageAccount {
                                label: account.label.clone(),
                            },
                            fetched_at: format_iso_ms(now_ms),
                            source_id: source.id().to_owned(),
                            source_label: source.label().to_owned(),
                            icon: Some(source.icon().to_owned()),
                            default_enabled: Some(source.default_enabled()),
                            provider_instances: None,
                            refresh: Some(UsageRefresh::Manual),
                            report: UsageEntryReport::NotFetched,
                            successful_at: None,
                            refresh_deferred: None,
                            last_successful: None,
                            login_errors: login_errors.clone(),
                        },
                    };
                    self.store_and_emit(&entry, now_ms, false);
                    on_update(entry);
                    continue;
                }
                if let Some(retry_at_ms) = self
                    .rate_limiter
                    .active_retry_at(&account.locator_key, now_ms)
                {
                    let meta = UsageEntryMeta {
                        source_id: source.id(),
                        source_label: source.label(),
                        icon: source.icon(),
                        default_enabled: source.default_enabled(),
                        refresh_policy: source.refresh_policy(),
                        account: &account,
                        report_id: &report_id,
                        now_ms,
                        cached: cached.as_ref(),
                        provider_instances: None,
                        login_errors: login_errors.clone(),
                    };
                    let entry = self.build_backoff_entry(
                        meta,
                        retry_at_ms,
                        "Rate limited.".to_owned(),
                        "rate_limited".to_owned(),
                    );
                    self.store_and_emit(&entry, now_ms, true);
                    on_update(entry);
                    continue;
                }
                let src = Arc::clone(&source);
                let fetch_ctx = ctx.clone();
                let login_errs = login_errors.clone();
                let config_ref = Arc::clone(&self.config);
                let rate_limiter = Arc::clone(&self.rate_limiter);
                join_set.spawn(async move {
                    // Re-verify Check usage immediately before plugin fetch.
                    if !config_ref.usage_enabled() {
                        return None;
                    }
                    let raw = src.fetch(&account, &fetch_ctx).await;
                    let entry = finalize_entry(
                        UsageEntryMeta {
                            source_id: src.id(),
                            source_label: src.label(),
                            icon: src.icon(),
                            default_enabled: src.default_enabled(),
                            refresh_policy: src.refresh_policy(),
                            account: &account,
                            report_id: &report_id,
                            now_ms,
                            cached: cached.as_ref(),
                            provider_instances: None,
                            login_errors: login_errs,
                        },
                        raw,
                        &rate_limiter,
                    );
                    Some((entry, now_ms))
                });
            }
        }

        while let Some(joined) = join_set.join_next().await {
            if !self.is_enabled() {
                join_set.abort_all();
                return Ok(());
            }
            if let Ok(Some((entry, ts))) = joined {
                self.store_and_emit(&entry, ts, true);
                on_update(entry);
            }
        }

        Ok(())
    }

    /// Maps current reports into legacy `provider.usage.list.response` format.
    pub async fn list_legacy_provider_usage(&self) -> (String, Vec<ProviderUsage>) {
        let now_ms = (self.scope_provider)().now_ms();
        let fetched_at = format_iso_ms(now_ms);
        if !self.is_enabled() {
            return (fetched_at, Vec::new());
        }
        let mut entries = Vec::new();
        let _ = self
            .list_reports(ListReportsOptions::default(), |entry| entries.push(entry))
            .await;
        let providers = entries
            .into_iter()
            .filter_map(|entry| {
                let report = match entry.report {
                    UsageEntryReport::Available(a) => UsageReport::Available(a),
                    UsageEntryReport::Unavailable { problem } => {
                        UsageReport::Unavailable { problem }
                    }
                    UsageEntryReport::Error { error, retry_at } => {
                        UsageReport::Error { error, retry_at }
                    }
                    UsageEntryReport::NotFetched => return None,
                };
                Some(ProviderUsage {
                    id: entry.source_id,
                    label: entry.source_label,
                    report,
                })
            })
            .collect();
        (fetched_at, providers)
    }

    fn build_backoff_entry(
        &self,
        meta: UsageEntryMeta<'_>,
        retry_at_ms: i64,
        error_msg: String,
        deferred_reason: String,
    ) -> UsageReportEntry {
        let UsageEntryMeta {
            source_id,
            source_label,
            icon,
            default_enabled,
            refresh_policy,
            account,
            report_id,
            now_ms,
            cached,
            provider_instances,
            login_errors,
        } = meta;
        let retry_at = format_iso_ms(retry_at_ms);
        let refresh = (refresh_policy == UsageRefresh::Manual).then_some(UsageRefresh::Manual);
        if let Some(prev) = cached
            && let (Some(ok_ms), Some(last_ok)) =
                (prev.last_successful_ms, prev.last_successful.clone())
        {
            if now_ms.saturating_sub(ok_ms) <= TRANSIENT_BACKOFF_GRACE_MS {
                return UsageReportEntry {
                    id: report_id.to_owned(),
                    account: UsageAccount {
                        label: account.label.clone(),
                    },
                    fetched_at: format_iso_ms(now_ms),
                    source_id: source_id.to_owned(),
                    source_label: source_label.to_owned(),
                    icon: Some(icon.to_owned()),
                    default_enabled: Some(default_enabled),
                    provider_instances,
                    refresh,
                    report: UsageEntryReport::Available(last_ok.report.clone()),
                    successful_at: Some(last_ok.fetched_at.clone()),
                    refresh_deferred: Some(UsageRefreshDeferred {
                        reason: deferred_reason,
                        retry_at,
                    }),
                    last_successful: Some(last_ok),
                    login_errors,
                };
            }
            return UsageReportEntry {
                id: report_id.to_owned(),
                account: UsageAccount {
                    label: account.label.clone(),
                },
                fetched_at: format_iso_ms(now_ms),
                source_id: source_id.to_owned(),
                source_label: source_label.to_owned(),
                icon: Some(icon.to_owned()),
                default_enabled: Some(default_enabled),
                provider_instances,
                refresh,
                report: UsageEntryReport::Error {
                    error: error_msg,
                    retry_at: Some(retry_at),
                },
                successful_at: Some(last_ok.fetched_at.clone()),
                refresh_deferred: None,
                last_successful: Some(last_ok),
                login_errors,
            };
        }

        UsageReportEntry {
            id: report_id.to_owned(),
            account: UsageAccount {
                label: account.label.clone(),
            },
            fetched_at: format_iso_ms(now_ms),
            source_id: source_id.to_owned(),
            source_label: source_label.to_owned(),
            icon: Some(icon.to_owned()),
            default_enabled: Some(default_enabled),
            provider_instances,
            refresh,
            report: UsageEntryReport::Error {
                error: error_msg,
                retry_at: Some(retry_at),
            },
            successful_at: None,
            refresh_deferred: None,
            last_successful: None,
            login_errors,
        }
    }

    fn store_and_emit(&self, entry: &UsageReportEntry, now_ms: i64, broadcast: bool) {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let (last_successful_ms, last_successful) = match (&entry.report, &entry.last_successful) {
            (UsageEntryReport::Available(avail), Some(existing_last))
                if entry.refresh_deferred.is_some() =>
            {
                let ms = cache
                    .get(&entry.id)
                    .and_then(|c| c.last_successful_ms)
                    .or_else(|| parse_iso_ms(&existing_last.fetched_at));
                let _ = avail;
                (ms, Some(existing_last.clone()))
            }
            (UsageEntryReport::Available(avail), _) => (
                Some(now_ms),
                Some(UsageLastSuccessful {
                    fetched_at: entry.fetched_at.clone(),
                    report: avail.clone(),
                }),
            ),
            (_, Some(existing_last)) => {
                let ms = cache
                    .get(&entry.id)
                    .and_then(|c| c.last_successful_ms)
                    .or_else(|| parse_iso_ms(&existing_last.fetched_at));
                (ms, Some(existing_last.clone()))
            }
            _ => cache
                .get(&entry.id)
                .map(|c| (c.last_successful_ms, c.last_successful.clone()))
                .unwrap_or((None, None)),
        };
        cache.insert(
            entry.id.clone(),
            CachedReport {
                entry: entry.clone(),
                last_successful_ms,
                last_successful,
            },
        );
        drop(cache);
        if broadcast {
            let _ = self.updates_tx.send(entry.clone());
        }
    }

    fn load_provider_instances(&self) -> Vec<crate::provider_instances::ProviderInstanceRecord> {
        self.provider_instances
            .as_ref()
            .and_then(|s| s.list().ok())
            .unwrap_or_default()
    }
}

struct UsageEntryMeta<'a> {
    source_id: &'a str,
    source_label: &'a str,
    icon: &'a str,
    default_enabled: bool,
    refresh_policy: UsageRefresh,
    account: &'a UsageAccountRef,
    report_id: &'a str,
    now_ms: i64,
    cached: Option<&'a CachedReport>,
    provider_instances: Option<Vec<UsageProviderInstanceRef>>,
    login_errors: Option<Vec<UsageLoginError>>,
}

fn finalize_entry(
    meta: UsageEntryMeta<'_>,
    raw: UsageReport,
    rate_limiter: &RateLimitTracker,
) -> UsageReportEntry {
    let UsageEntryMeta {
        source_id,
        source_label,
        icon,
        default_enabled,
        refresh_policy,
        account,
        report_id,
        now_ms,
        cached,
        provider_instances,
        login_errors,
    } = meta;
    let fetched_at = format_iso_ms(now_ms);
    let refresh = (refresh_policy == UsageRefresh::Manual).then_some(UsageRefresh::Manual);

    match raw {
        UsageReport::Available(avail) => {
            rate_limiter.record_success(&account.locator_key);
            UsageReportEntry {
                id: report_id.to_owned(),
                account: UsageAccount {
                    label: account.label.clone(),
                },
                fetched_at: fetched_at.clone(),
                source_id: source_id.to_owned(),
                source_label: source_label.to_owned(),
                icon: Some(icon.to_owned()),
                default_enabled: Some(default_enabled),
                provider_instances,
                refresh,
                report: UsageEntryReport::Available(avail.clone()),
                successful_at: Some(fetched_at.clone()),
                refresh_deferred: None,
                last_successful: Some(UsageLastSuccessful {
                    fetched_at,
                    report: avail,
                }),
                login_errors,
            }
        }
        UsageReport::Unavailable { problem } => {
            let prev_last = cached.and_then(|c| c.last_successful.clone());
            let prev_ok_at = prev_last.as_ref().map(|l| l.fetched_at.clone());
            UsageReportEntry {
                id: report_id.to_owned(),
                account: UsageAccount {
                    label: account.label.clone(),
                },
                fetched_at,
                source_id: source_id.to_owned(),
                source_label: source_label.to_owned(),
                icon: Some(icon.to_owned()),
                default_enabled: Some(default_enabled),
                provider_instances,
                refresh,
                report: UsageEntryReport::Unavailable { problem },
                successful_at: prev_ok_at,
                refresh_deferred: None,
                last_successful: prev_last,
                login_errors,
            }
        }
        UsageReport::Error { error, retry_at } => {
            let prev_ok_ms = cached.and_then(|c| c.last_successful_ms);
            let prev_last = cached.and_then(|c| c.last_successful.clone());
            if let (Some(retry_str), Some(ok_ms), Some(last_ok)) =
                (retry_at.as_deref(), prev_ok_ms, prev_last.clone())
                && now_ms.saturating_sub(ok_ms) <= TRANSIENT_BACKOFF_GRACE_MS
            {
                return UsageReportEntry {
                    id: report_id.to_owned(),
                    account: UsageAccount {
                        label: account.label.clone(),
                    },
                    fetched_at,
                    source_id: source_id.to_owned(),
                    source_label: source_label.to_owned(),
                    icon: Some(icon.to_owned()),
                    default_enabled: Some(default_enabled),
                    provider_instances,
                    refresh,
                    report: UsageEntryReport::Available(last_ok.report.clone()),
                    successful_at: Some(last_ok.fetched_at.clone()),
                    refresh_deferred: Some(UsageRefreshDeferred {
                        reason: "rate_limited".to_owned(),
                        retry_at: retry_str.to_owned(),
                    }),
                    last_successful: Some(last_ok),
                    login_errors,
                };
            }
            UsageReportEntry {
                id: report_id.to_owned(),
                account: UsageAccount {
                    label: account.label.clone(),
                },
                fetched_at,
                source_id: source_id.to_owned(),
                source_label: source_label.to_owned(),
                icon: Some(icon.to_owned()),
                default_enabled: Some(default_enabled),
                provider_instances,
                refresh,
                report: UsageEntryReport::Error { error, retry_at },
                successful_at: prev_last.as_ref().map(|l| l.fetched_at.clone()),
                refresh_deferred: None,
                last_successful: prev_last,
                login_errors,
            }
        }
    }
}

fn source_matches_provider(source: &dyn UsageSource, base_provider: &str) -> bool {
    if source.id().eq_ignore_ascii_case(base_provider) {
        return true;
    }
    source
        .provider_ids()
        .iter()
        .any(|p| p.eq_ignore_ascii_case(base_provider))
}

fn find_linked_instances(
    source: &dyn UsageSource,
    instances: &[crate::provider_instances::ProviderInstanceRecord],
) -> Vec<UsageProviderInstanceRef> {
    instances
        .iter()
        .filter(|inst| source_matches_provider(source, &inst.extends))
        .map(|inst| UsageProviderInstanceRef {
            id: inst.instance_id.clone(),
            label: inst.display_name.clone(),
        })
        .collect()
}

/// Helper to build a default empty [`AvailableUsageReport`] for tests.
pub fn empty_available_report() -> AvailableUsageReport {
    AvailableUsageReport {
        plan_label: None,
        observed_at: None,
        windows: Vec::new(),
        balances: None,
        details: None,
    }
}
