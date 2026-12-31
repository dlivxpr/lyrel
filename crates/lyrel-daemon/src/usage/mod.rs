//! Read-only pure-Rust **Usage source** trait, discovery scope, redaction, and streaming service.

pub mod http;
pub mod service;
pub mod sources;

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{SecondsFormat, TimeZone, Utc};
use lyrel_protocol::session::providers_usage::{
    ProviderUsageTone, UsageLoginErrorReport, UsageRefresh, UsageReport,
};
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

use crate::usage::http::UsageHttpClient;

/// Boxed async future returned by [`UsageSource::fetch`].
pub type UsageFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Wrapper for credential material whose `Debug` impl always redacts the value.
#[derive(Clone, PartialEq, Eq)]
pub struct UsageSecret(String);

impl UsageSecret {
    /// Wraps a raw credential string.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Borrows the raw credential for HTTP `Authorization` headers only.
    /// Never pass this value to logs, error messages, or serialized JSON.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for UsageSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

/// Discovered account reference produced by [`UsageSource::discover`].
#[derive(Clone)]
pub struct UsageAccountRef {
    /// Stable per-source account identifier hashed into the daemon's **Report ID**.
    pub account_key: String,
    /// Optional human-readable account label.
    pub label: Option<String>,
    /// Key used for per-login rate-limit backoff (defaults to `account_key`).
    pub locator_key: String,
    /// Source-specific credential payload (tokens/keys/metadata). Never serialized to clients.
    pub credentials: BTreeMap<String, UsageSecret>,
}

impl fmt::Debug for UsageAccountRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageAccountRef")
            .field("account_key", &self.account_key)
            .field("label", &self.label)
            .field("locator_key", &self.locator_key)
            .field(
                "credential_keys",
                &self.credentials.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

impl UsageAccountRef {
    /// Constructs an account reference with a primary token under `"token"`.
    pub fn with_token(
        account_key: impl Into<String>,
        label: Option<String>,
        locator_key: impl Into<String>,
        token: impl Into<String>,
    ) -> Self {
        let mut credentials = BTreeMap::new();
        credentials.insert("token".to_owned(), UsageSecret::new(token));
        Self {
            account_key: account_key.into(),
            label,
            locator_key: locator_key.into(),
            credentials,
        }
    }

    /// Returns a redacted secret value by key.
    pub fn secret(&self, key: &str) -> Option<&str> {
        self.credentials.get(key).map(UsageSecret::expose)
    }

    /// Collects all secret strings so error sanitizers can scrub them defensively.
    pub fn secret_values(&self) -> Vec<&str> {
        self.credentials
            .values()
            .map(UsageSecret::expose)
            .filter(|v| v.len() >= 4)
            .collect()
    }
}

/// Failed login store probe emitted by [`UsageSource::discover`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLoginErrorEntry {
    /// Harness or credential store identifier (e.g. `"claude-credentials"`, `"opencode-db"`).
    pub harness: String,
    /// Structured unavailable or error report.
    pub report: UsageLoginErrorReport,
}

/// Result of running [`UsageSource::discover`].
#[derive(Debug, Clone, Default)]
pub struct UsageDiscoveryResult {
    /// Valid discovered accounts eligible for quota fetch.
    pub accounts: Vec<UsageAccountRef>,
    /// Non-fatal discovery errors aggregated on emitted reports.
    pub login_errors: Vec<UsageLoginErrorEntry>,
}

/// Explicit injectable environment, directories, CLI overrides, and endpoint overrides for
/// 100% isolated offline testing without touching real user credentials or public endpoints.
#[derive(Debug, Clone, Default)]
pub struct UsageDiscoveryScope {
    /// Injected environment variables (case-sensitive keys; use helper `env()`).
    pub env: HashMap<String, String>,
    /// Optional home directory override (`HOME` / `USERPROFILE`).
    pub home_dir: Option<PathBuf>,
    /// Optional Windows `%APPDATA%` override.
    pub app_data_dir: Option<PathBuf>,
    /// Optional `$XDG_CONFIG_HOME` override.
    pub xdg_config_home: Option<PathBuf>,
    /// Optional `$XDG_DATA_HOME` override.
    pub xdg_data_home: Option<PathBuf>,
    /// Optional `PATH` override.
    pub path_env: Option<String>,
    /// Optional CLI executable overrides keyed by tool name (e.g. `"omp"`).
    pub cli_overrides: HashMap<String, PathBuf>,
    /// Optional base URL overrides keyed by source ID (e.g. `"claude"`, `"codex"`).
    pub endpoint_overrides: HashMap<String, String>,
    /// Optional deterministic clock override in epoch milliseconds.
    pub now_ms: Option<i64>,
}

impl UsageDiscoveryScope {
    /// Builds a completely empty, isolated discovery scope (safe for unit/E2E tests).
    pub fn empty() -> Self {
        Self::default()
    }

    /// Builds a production scope snapshot from the current process environment.
    pub fn from_process() -> Self {
        let env: HashMap<String, String> = std::env::vars().collect();
        let home_dir = env
            .get("HOME")
            .or_else(|| env.get("USERPROFILE"))
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let app_data_dir = env
            .get("APPDATA")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let xdg_config_home = env
            .get("XDG_CONFIG_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let xdg_data_home = env
            .get("XDG_DATA_HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let path_env = env.get("PATH").cloned();
        Self {
            env,
            home_dir,
            app_data_dir,
            xdg_config_home,
            xdg_data_home,
            path_env,
            cli_overrides: HashMap::new(),
            endpoint_overrides: HashMap::new(),
            now_ms: None,
        }
    }

    /// Looks up a non-empty environment variable value from the injected map.
    pub fn env(&self, key: &str) -> Option<&str> {
        self.env
            .get(key)
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Returns whether an environment variable is set to a truthy value (`1`, `true`, `yes`).
    pub fn env_truthy(&self, key: &str) -> bool {
        self.env(key)
            .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
    }

    /// Resolves `$XDG_CONFIG_HOME`, falling back to `<home>/.config`.
    pub fn config_home(&self) -> Option<PathBuf> {
        self.xdg_config_home
            .clone()
            .or_else(|| self.env("XDG_CONFIG_HOME").map(PathBuf::from))
            .or_else(|| self.home_dir.as_ref().map(|h| h.join(".config")))
    }

    /// Resolves `$XDG_DATA_HOME`, falling back to `<home>/.local/share`.
    pub fn data_home(&self) -> Option<PathBuf> {
        self.xdg_data_home
            .clone()
            .or_else(|| self.env("XDG_DATA_HOME").map(PathBuf::from))
            .or_else(|| {
                self.home_dir
                    .as_ref()
                    .map(|h| h.join(".local").join("share"))
            })
    }

    /// Resolves Windows `%APPDATA%` when set.
    pub fn app_data(&self) -> Option<PathBuf> {
        self.app_data_dir
            .clone()
            .or_else(|| self.env("APPDATA").map(PathBuf::from))
    }

    /// Resolves the current clock in epoch milliseconds.
    pub fn now_ms(&self) -> i64 {
        self.now_ms.unwrap_or_else(now_epoch_ms)
    }

    /// Looks up an optional CLI executable override.
    pub fn cli_override(&self, name: &str) -> Option<&Path> {
        self.cli_overrides.get(name).map(PathBuf::as_path)
    }

    /// Looks up an optional base URL override for `source_id`.
    pub fn endpoint_override(&self, source_id: &str) -> Option<&str> {
        self.endpoint_overrides.get(source_id).map(String::as_str)
    }
}

/// Shared execution context passed to [`UsageSource::fetch`].
#[derive(Clone)]
pub struct UsageFetchContext {
    /// Proxy-routed, redirect-refusing HTTP client.
    pub http: UsageHttpClient,
    /// Snapshot timestamp in epoch milliseconds.
    pub now_ms: i64,
    /// Optional base URL overrides keyed by source ID.
    pub endpoint_overrides: HashMap<String, String>,
    /// Optional CLI overrides keyed by tool name.
    pub cli_overrides: HashMap<String, PathBuf>,
    /// Optional `PATH` override for subprocess sources.
    pub path_env: Option<String>,
    /// 24-hour profile cache (max 128 entries) shared across fetches.
    pub profile_cache: Arc<UsageProfileCache>,
    /// Per-login-locator rate-limit backoff tracker (used by `claude`).
    pub rate_limiter: Arc<RateLimitTracker>,
}

impl UsageFetchContext {
    /// Resolves an endpoint URL using `endpoint_overrides[key]` or `default_base`.
    pub fn base_url<'a>(&'a self, key: &str, default_base: &'a str) -> &'a str {
        self.endpoint_overrides
            .get(key)
            .map(String::as_str)
            .unwrap_or(default_base)
            .trim_end_matches('/')
    }

    /// Looks up an optional CLI executable override.
    pub fn cli_override(&self, name: &str) -> Option<&Path> {
        self.cli_overrides.get(name).map(PathBuf::as_path)
    }
}

/// Read-only **Usage source** adapter contract (ADR-0004).
pub trait UsageSource: Send + Sync {
    /// Canonical stable identifier (e.g. `"claude"`, `"openrouter-host"`).
    fn id(&self) -> &'static str;
    /// Display label for the UI.
    fn label(&self) -> &'static str;
    /// Icon key matched by the client `ProviderIcon` / `Icon` registry.
    fn icon(&self) -> &'static str {
        self.id()
    }
    /// Whether this source is enabled by default in UI summaries.
    fn default_enabled(&self) -> bool {
        true
    }
    /// Refresh policy (`Automatic` unless source prohibits polling, e.g. `antigravity`).
    fn refresh_policy(&self) -> UsageRefresh {
        UsageRefresh::Automatic
    }
    /// Optional list of provider IDs mapped to this source for **Provider instance** linking.
    fn provider_ids(&self) -> &'static [&'static str] {
        &[]
    }
    /// Discovers read-only local accounts and login errors within `scope`.
    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult;
    /// Optional async discovery hook (used by subprocess multi-account sources like `omp`).
    /// Defaults to delegating to synchronous [`Self::discover`].
    fn discover_async<'a>(
        &'a self,
        scope: &'a UsageDiscoveryScope,
        _ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageDiscoveryResult> {
        let result = self.discover(scope);
        Box::pin(async move { result })
    }
    /// Fetches a normalized [`UsageReport`] for one discovered account.
    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport>;
}

/// Resolves a CLI executable from `cli_overrides`, `PATH`, and common desktop install dirs.
pub fn resolve_cli_binary_with_fallbacks(
    scope: &UsageDiscoveryScope,
    override_keys: &[&str],
    names: &[&str],
) -> Option<PathBuf> {
    for key in override_keys {
        if let Some(bin) = scope.cli_override(key) {
            return Some(bin.to_path_buf());
        }
    }
    if let Some(path_var) = scope.path_env.as_deref() {
        for dir in std::env::split_paths(path_var) {
            for name in names {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    // Fallback dirs for GUI-launched daemons whose PATH excludes Homebrew / user bin dirs.
    let mut fallback_dirs: Vec<PathBuf> = Vec::new();
    if !cfg!(windows) {
        fallback_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        fallback_dirs.push(PathBuf::from("/usr/local/bin"));
    }
    if let Some(home) = &scope.home_dir {
        fallback_dirs.push(home.join(".local").join("bin"));
        fallback_dirs.push(home.join(".bun").join("bin"));
        fallback_dirs.push(home.join(".cache").join(".bun").join("bin"));
        fallback_dirs.push(home.join(".cargo").join("bin"));
    }
    for dir in fallback_dirs {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Composes a stable, opaque daemon **Report ID** (`<source_id>:<16hex>`).
pub fn compose_report_id(source_id: &str, account_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(source_id.as_bytes());
    hasher.update([0u8]);
    hasher.update(account_key.as_bytes());
    let digest = hasher.finalize();
    let hex = hex_prefix(&digest, 8);
    format!("{source_id}:{hex}")
}

/// Computes a short lowercase hex SHA-256 digest prefix of `bytes` (`chars = bytes_len * 2`).
pub fn sha256_hex_prefix(input: &[u8], bytes_len: usize) -> String {
    let digest = Sha256::digest(input);
    hex_prefix(&digest, bytes_len.min(digest.len()))
}

fn hex_prefix(digest: &[u8], bytes_len: usize) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes_len * 2);
    for byte in &digest[..bytes_len] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Current wall-clock time in epoch milliseconds.
pub fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Formats epoch milliseconds as UTC RFC 3339 with millisecond precision.
pub fn format_iso_ms(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Utc::now)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Parses an ISO-8601 timestamp string into epoch milliseconds.
pub fn parse_iso_ms(raw: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

/// Maps a used percentage (`0..=100`) to a semantic [`ProviderUsageTone`].
pub fn tone_for_used_pct(used_pct: f64) -> ProviderUsageTone {
    if used_pct >= 95.0 {
        ProviderUsageTone::Danger
    } else if used_pct >= 80.0 {
        ProviderUsageTone::Warning
    } else {
        ProviderUsageTone::Ok
    }
}

/// Scrubs explicit secret values and common token prefixes from error/log messages.
pub fn redact_secrets(message: &str, secrets: &[&str]) -> String {
    let mut out = message.to_owned();
    for secret in secrets {
        if secret.len() >= 4 && out.contains(secret) {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    // Redact Bearer / token header values defensively.
    for prefix in ["Bearer ", "bearer ", "token ", "Basic "] {
        let mut search_from = 0;
        while let Some(pos) = out[search_from..].find(prefix) {
            let start = search_from + pos + prefix.len();
            let end = out[start..]
                .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == ',' || c == ';')
                .map(|rel| start + rel)
                .unwrap_or(out.len());
            if end > start {
                out.replace_range(start..end, "[REDACTED]");
                search_from = start + "[REDACTED]".len();
            } else {
                search_from = start;
            }
        }
    }
    out
}

/// Parses a `Retry-After` HTTP header (delta seconds or HTTP-date) into an absolute epoch ms.
pub fn parse_retry_after_ms(header: &str, now_ms: i64) -> Option<i64> {
    let trimmed = header.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(seconds) = trimmed.parse::<i64>() {
        return (seconds >= 0).then(|| now_ms.saturating_add(seconds.saturating_mul(1_000)));
    }
    if let Ok(dt) = httpdate::parse_http_date(trimmed) {
        let ms = dt
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as i64)?;
        return (ms > now_ms).then_some(ms);
    }
    None
}

/// Reads a single value from VS Code / Cursor `ItemTable` SQLite DB strictly read-only.
pub fn read_sqlite_item_table_value(db_path: &Path, key: &str) -> Option<String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags).ok()?;
    let value: String = conn
        .query_row("SELECT value FROM ItemTable WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .ok()?;
    Some(value)
}

/// 24-hour TTL cache (max 128 entries) for auxiliary account profile metadata.
pub struct UsageProfileCache {
    entries: Mutex<BTreeMap<String, (i64, Option<String>)>>,
}

impl Default for UsageProfileCache {
    fn default() -> Self {
        Self::new()
    }
}

impl UsageProfileCache {
    const TTL_MS: i64 = 24 * 60 * 60 * 1_000;
    const MAX_ENTRIES: usize = 128;

    /// Creates an empty profile cache.
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
        }
    }

    /// Returns a cached profile label if present and unexpired.
    pub fn get(&self, key: &str, now_ms: i64) -> Option<Option<String>> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let (stored_at, val) = guard.get(key)?;
        if now_ms.saturating_sub(*stored_at) < Self::TTL_MS {
            Some(val.clone())
        } else {
            None
        }
    }

    /// Stores a profile label, evicting the oldest entry if above 128 entries.
    pub fn insert(&self, key: String, now_ms: i64, value: Option<String>) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= Self::MAX_ENTRIES
            && !guard.contains_key(&key)
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| k.clone())
        {
            guard.remove(&oldest_key);
        }
        guard.insert(key, (now_ms, value));
    }
}

/// Exponential per-login-locator rate-limit backoff tracker matching Paseo's `rate-limit.ts`.
pub struct RateLimitTracker {
    entries: Mutex<HashMap<String, BackoffState>>,
    jitter_fn: Arc<dyn Fn(i64) -> i64 + Send + Sync>,
}

#[derive(Debug, Clone)]
struct BackoffState {
    strikes: u32,
    retry_at_ms: i64,
}

const RATE_LIMIT_FLOORS_MS: [i64; 4] = [5 * 60_000, 15 * 60_000, 30 * 60_000, 60 * 60_000];
const MAX_JITTER_MS: i64 = 2 * 60_000;

impl Default for RateLimitTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimitTracker {
    /// Creates a rate-limit tracker using OS entropy for 0–20% jitter (capped at 2m).
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            jitter_fn: Arc::new(|base_ms| {
                let cap = (base_ms / 5).min(MAX_JITTER_MS);
                if cap <= 0 {
                    return 0;
                }
                let mut buf = [0u8; 8];
                let _ = getrandom::fill(&mut buf);
                let raw = u64::from_le_bytes(buf);
                (raw % (cap as u64 + 1)) as i64
            }),
        }
    }

    /// Creates a tracker with a deterministic jitter function for unit/integration tests.
    pub fn with_jitter<F>(jitter_fn: F) -> Self
    where
        F: Fn(i64) -> i64 + Send + Sync + 'static,
    {
        Self {
            entries: Mutex::new(HashMap::new()),
            jitter_fn: Arc::new(jitter_fn),
        }
    }

    /// Returns the active `retry_at_ms` if `locator_key` is currently backed off.
    pub fn active_retry_at(&self, locator_key: &str, now_ms: i64) -> Option<i64> {
        let guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get(locator_key)?;
        (state.retry_at_ms > now_ms).then_some(state.retry_at_ms)
    }

    /// Records a 429 response for `locator_key`, honoring a longer `Retry-After`, and returns the
    /// computed `retry_at_ms`.
    pub fn record_rate_limit(
        &self,
        locator_key: &str,
        now_ms: i64,
        retry_after_header: Option<&str>,
    ) -> i64 {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let strikes = guard.get(locator_key).map_or(0, |s| s.strikes);
        let floor_idx = (strikes as usize).min(RATE_LIMIT_FLOORS_MS.len() - 1);
        let floor_ms = RATE_LIMIT_FLOORS_MS[floor_idx];
        let header_ms = retry_after_header
            .and_then(|h| parse_retry_after_ms(h, now_ms))
            .map(|abs| abs.saturating_sub(now_ms))
            .unwrap_or(0);
        let base_wait_ms = floor_ms.max(header_ms);
        let jitter_ms = (self.jitter_fn)(base_wait_ms).clamp(0, MAX_JITTER_MS);
        let retry_at_ms = now_ms.saturating_add(base_wait_ms.saturating_add(jitter_ms));
        guard.insert(
            locator_key.to_owned(),
            BackoffState {
                strikes: strikes.saturating_add(1),
                retry_at_ms,
            },
        );
        retry_at_ms
    }

    /// Decays strikes by 1 on a successful fetch and clears the active cooldown.
    pub fn record_success(&self, locator_key: &str) {
        let mut guard = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.get_mut(locator_key) else {
            return;
        };
        if state.strikes <= 1 {
            guard.remove(locator_key);
        } else {
            state.strikes -= 1;
            state.retry_at_ms = 0;
        }
    }
}
