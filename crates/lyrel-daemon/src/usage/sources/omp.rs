//! Built-in read-only **Usage source** for `omp` (subprocess `omp usage --json`).
//!
//! Aligned with Paseo `plugins/omp-usage-source/server/usage.ts`:
//! - Splits `reports[]` and OAuth-rejected/expired `accountsWithoutUsage[]` into independent
//!   per-account cards labeled `"{Provider} · {identity}"`.
//! - Parses numeric epoch-ms timestamps (`resetsAt`, `fetchedAt`, `generatedAt`) as well as ISO strings.
//! - Reads `window.durationMs` (falling back to `window.durationSeconds`) and computes `short_label`.
//! - Enforces strict safety caps: `shell: false`, `NO_COLOR=1`, `10s` timeout, `4 MiB` stdout cap,
//!   `256 KiB` stderr cap, and clean process termination on timeout or overflow.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageUnit, ProviderUsageWindow,
    UsageProblem, UsageReport,
};
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, resolve_cli_binary_with_fallbacks,
    sha256_hex_prefix, tone_for_used_pct,
};

/// Subprocess execution timeout for `omp usage --json` (`10s`).
pub const OMP_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum stdout bytes accepted from `omp usage --json` (`4 MiB`).
pub const OMP_MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum stderr bytes accepted from `omp usage --json` (`256 KiB`).
pub const OMP_MAX_STDERR_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
struct MappedOmpAccount {
    account_key: String,
    label: String,
    report: UsageReport,
}

/// Read-only Oh My Pi (`omp`) CLI usage adapter splitting each provider account into its own card.
pub struct OmpUsageSource {
    /// Last discovered per-account reports keyed by `account_key` so `fetch` avoids re-spawning
    /// `omp usage --json` for every account card in the same refresh cycle.
    snapshot_cache: Mutex<HashMap<String, UsageReport>>,
}

impl Default for OmpUsageSource {
    fn default() -> Self {
        Self::new()
    }
}

impl OmpUsageSource {
    /// Creates a new [`OmpUsageSource`] with an empty snapshot cache.
    pub fn new() -> Self {
        Self {
            snapshot_cache: Mutex::new(HashMap::new()),
        }
    }
}

impl UsageSource for OmpUsageSource {
    fn id(&self) -> &'static str {
        "omp"
    }

    fn label(&self) -> &'static str {
        "Oh My Pi"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["omp"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if let Some(bin) = resolve_omp_binary(scope) {
            result.accounts.push(UsageAccountRef::with_token(
                "omp-cli",
                Some("Oh My Pi".to_owned()),
                "omp-cli",
                bin.to_string_lossy().into_owned(),
            ));
        }
        result
    }

    fn discover_async<'a>(
        &'a self,
        scope: &'a UsageDiscoveryScope,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageDiscoveryResult> {
        Box::pin(async move {
            let mut result = UsageDiscoveryResult::default();
            let Some(bin) = resolve_omp_binary(scope) else {
                return result;
            };
            let bin_str = bin.to_string_lossy().into_owned();
            match run_omp_usage(
                &bin,
                OMP_TIMEOUT,
                OMP_MAX_STDOUT_BYTES,
                OMP_MAX_STDERR_BYTES,
            )
            .await
            {
                Ok(json) => {
                    let mapped = map_omp_accounts(&json, ctx.now_ms, &bin_str);
                    if mapped.is_empty() {
                        result.accounts.push(UsageAccountRef::with_token(
                            "omp-cli",
                            Some("Oh My Pi".to_owned()),
                            "omp-cli",
                            bin_str,
                        ));
                        return result;
                    }
                    let mut cache = self
                        .snapshot_cache
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    for item in mapped {
                        cache.insert(item.account_key.clone(), item.report);
                        let mut credentials = BTreeMap::new();
                        credentials.insert("token".to_owned(), UsageSecret::new(bin_str.clone()));
                        credentials.insert(
                            "account_key".to_owned(),
                            UsageSecret::new(item.account_key.clone()),
                        );
                        result.accounts.push(UsageAccountRef {
                            account_key: item.account_key.clone(),
                            label: Some(item.label),
                            locator_key: item.account_key,
                            credentials,
                        });
                    }
                }
                Err(_) => {
                    result.accounts.push(UsageAccountRef::with_token(
                        "omp-cli",
                        Some("Oh My Pi".to_owned()),
                        "omp-cli",
                        bin_str,
                    ));
                }
            }
            result
        })
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            if let Some(cached_key) = account.secret("account_key")
                && let Some(report) = self
                    .snapshot_cache
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(cached_key)
            {
                return report;
            }

            let binary = ctx
                .cli_override("omp")
                .map(PathBuf::from)
                .or_else(|| account.secret("token").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("omp"));
            let bin_str = binary.to_string_lossy().into_owned();

            match run_omp_usage(
                &binary,
                OMP_TIMEOUT,
                OMP_MAX_STDOUT_BYTES,
                OMP_MAX_STDERR_BYTES,
            )
            .await
            {
                Ok(json) => {
                    if let Some(target_key) = account.secret("account_key") {
                        let mapped = map_omp_accounts(&json, ctx.now_ms, &bin_str);
                        if let Some(hit) = mapped.into_iter().find(|m| m.account_key == target_key)
                        {
                            return hit.report;
                        }
                    }
                    parse_omp_payload(&json, ctx.now_ms)
                }
                Err(msg) => UsageReport::Error {
                    error: redact_secrets(&msg, &[]),
                    retry_at: None,
                },
            }
        })
    }
}

fn resolve_omp_binary(scope: &UsageDiscoveryScope) -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["omp.exe"]
    } else {
        &["omp"]
    };
    resolve_cli_binary_with_fallbacks(scope, &["omp"], names)
}

async fn read_capped<R: AsyncRead + Unpin>(
    mut reader: R,
    cap: usize,
) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .await
            .map_err(|_| "stream read failed")?;
        if n == 0 {
            break;
        }
        if out.len().saturating_add(n) > cap {
            return Err("output exceeded limit");
        }
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

/// Runs `omp usage --json` with strict `shell: false`, timeout, and stdout/stderr caps.
pub async fn run_omp_usage(
    binary: &std::path::Path,
    timeout: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<Value, String> {
    let mut cmd = Command::new(binary);
    cmd.args(["usage", "--json"])
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|_| "Failed to spawn omp CLI.".to_owned())?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture omp stdout.".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture omp stderr.".to_owned())?;

    let out_fut = read_capped(stdout, max_stdout);
    let err_fut = read_capped(stderr, max_stderr);
    tokio::pin!(out_fut);
    tokio::pin!(err_fut);

    let run_fut = async {
        let mut out_bytes = None;
        let mut err_bytes = None;
        loop {
            tokio::select! {
                res = &mut out_fut, if out_bytes.is_none() => {
                    match res {
                        Ok(b) => out_bytes = Some(b),
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err("omp usage stdout exceeded 4 MiB limit.".to_owned());
                        }
                    }
                }
                res = &mut err_fut, if err_bytes.is_none() => {
                    match res {
                        Ok(b) => err_bytes = Some(b),
                        Err(_) => {
                            let _ = child.kill().await;
                            let _ = child.wait().await;
                            return Err("omp usage stderr exceeded 256 KiB limit.".to_owned());
                        }
                    }
                }
                else => break,
            }
        }
        let status = child
            .wait()
            .await
            .map_err(|_| "Failed waiting on omp CLI.".to_owned())?;
        Ok::<_, String>((
            status,
            out_bytes.unwrap_or_default(),
            err_bytes.unwrap_or_default(),
        ))
    };

    let (status, stdout_bytes, stderr_bytes) = match tokio::time::timeout(timeout, run_fut).await {
        Ok(res) => res?,
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(format!("omp usage timed out after {}s.", timeout.as_secs()));
        }
    };

    if !status.success() {
        let stderr_note = String::from_utf8_lossy(&stderr_bytes);
        let _ = redact_secrets(stderr_note.trim(), &[]);
        return Err(format!(
            "omp usage exited with status {}.",
            status.code().unwrap_or(-1)
        ));
    }

    serde_json::from_slice(&stdout_bytes).map_err(|_| "omp usage returned invalid JSON.".to_owned())
}

fn non_empty_str(val: Option<&Value>) -> Option<String> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_timestamp_iso(val: Option<&Value>) -> Option<String> {
    let v = val?;
    if let Some(ms) = v.as_i64() {
        return (ms > 0).then(|| format_iso_ms(ms));
    }
    if let Some(ms) = v.as_f64() {
        return (ms.is_finite() && ms > 0.0).then(|| format_iso_ms(ms as i64));
    }
    v.as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_duration_seconds(lim: &Value) -> Option<u64> {
    if let Some(ms) = lim.pointer("/window/durationMs").and_then(Value::as_f64)
        && ms.is_finite()
        && ms > 0.0
    {
        return Some((ms / 1000.0).round() as u64);
    }
    lim.pointer("/window/durationSeconds")
        .and_then(Value::as_u64)
        .filter(|s| *s > 0)
}

fn format_provider_name(provider: &str) -> String {
    match provider.trim().to_ascii_lowercase().as_str() {
        "anthropic" => "Anthropic".to_owned(),
        "openai-codex" => "OpenAI Codex".to_owned(),
        "github-copilot" => "GitHub Copilot".to_owned(),
        "cursor" => "Cursor".to_owned(),
        "kimi-code" | "kimi-code-global" => "Kimi".to_owned(),
        "minimax-code" => "MiniMax".to_owned(),
        "opencode-go" => "OpenCode Go".to_owned(),
        "muse-code" => "Muse Code".to_owned(),
        "xai-oauth" => "xAI".to_owned(),
        "zai" => "Z.AI".to_owned(),
        "ollama" => "Ollama".to_owned(),
        "ollama-cloud" => "Ollama Cloud".to_owned(),
        "kiro" => "Kiro".to_owned(),
        "devin" => "Devin".to_owned(),
        "factory-droid" => "Factory Droid".to_owned(),
        "cline-pass" => "Cline".to_owned(),
        "alibaba-token-plan" => "Alibaba".to_owned(),
        other => other
            .split(['-', '_'])
            .filter(|s| !s.is_empty())
            .map(|w| {
                let mut chars = w.chars();
                match chars.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

fn provider_slug(provider: &str) -> String {
    let mut out = String::new();
    for ch in provider.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "account".to_owned()
    } else {
        trimmed.chars().take(32).collect()
    }
}

fn base_short_window(window_id: Option<&str>, duration_seconds: Option<u64>) -> Option<String> {
    if let Some(norm) = window_id
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .filter(|s| !s.is_empty())
    {
        match norm.as_str() {
            "5h" => return Some("5h".to_owned()),
            "7d" | "weekly" => return Some("wk".to_owned()),
            "monthly" | "30d" | "limit_month_total" => return Some("mo".to_owned()),
            "daily" | "1d" | "24h" => return Some("1d".to_owned()),
            _ => {}
        }
    }
    match duration_seconds {
        Some(18_000) => Some("5h".to_owned()),
        Some(604_800) => Some("wk".to_owned()),
        Some(86_400) => Some("1d".to_owned()),
        Some(secs) if secs % 86_400 == 0 => Some(format!("{}d", secs / 86_400)),
        Some(secs) if secs % 3_600 == 0 => Some(format!("{}h", secs / 3_600)),
        Some(secs) if secs % 60 == 0 => Some(format!("{}m", secs / 60)),
        _ => window_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned),
    }
}

fn resolve_short_label(lim: &Value, duration_seconds: Option<u64>) -> Option<String> {
    if let Some(explicit) = non_empty_str(lim.get("shortLabel")) {
        return Some(explicit);
    }
    let window_id = lim
        .pointer("/window/id")
        .or_else(|| lim.pointer("/scope/windowId"))
        .and_then(Value::as_str);
    let period = base_short_window(window_id, duration_seconds);
    let tier = non_empty_str(lim.pointer("/scope/tier"));
    match (period, tier) {
        (Some(p), Some(t)) => Some(format!("{p} {t}")),
        (Some(p), None) => Some(p),
        (None, Some(t)) => Some(t),
        (None, None) => None,
    }
}

fn unique_id(candidate: String, taken: &mut HashSet<String>) -> String {
    if taken.insert(candidate.clone()) {
        return candidate;
    }
    let mut suffix = 2usize;
    loop {
        let next = format!("{candidate}_{suffix}");
        if taken.insert(next.clone()) {
            return next;
        }
        suffix += 1;
    }
}

fn map_single_omp_report(report: &Value, fallback_now_ms: i64) -> AvailableUsageReport {
    let meta = report.get("metadata");
    let plan_label = meta.and_then(|m| {
        non_empty_str(m.get("subscriptionPlan"))
            .or_else(|| non_empty_str(m.get("planType")))
            .or_else(|| non_empty_str(m.get("plan")))
    });
    let observed_at = parse_timestamp_iso(report.get("fetchedAt"))
        .or_else(|| Some(format_iso_ms(fallback_now_ms)));

    let mut windows = Vec::new();
    let mut fallback_windows = Vec::new();
    let mut balances = Vec::new();
    let mut window_ids = HashSet::new();
    let mut balance_ids = HashSet::new();

    if let Some(limits) = report.get("limits").and_then(Value::as_array) {
        for (l_idx, lim) in limits.iter().enumerate() {
            let raw_id = non_empty_str(lim.get("id")).unwrap_or_else(|| format!("limit_{l_idx}"));
            let label = non_empty_str(lim.get("label"))
                .or_else(|| non_empty_str(lim.pointer("/window/label")))
                .unwrap_or_else(|| raw_id.clone());
            let duration_seconds = parse_duration_seconds(lim);
            let resets_at = parse_timestamp_iso(
                lim.pointer("/window/resetsAt")
                    .or_else(|| lim.get("resetsAt")),
            );
            let status = lim.get("status").and_then(Value::as_str);
            let is_summary = lim.pointer("/scope/shared").and_then(Value::as_bool) == Some(true)
                && lim.pointer("/scope/modelId").is_none()
                && lim.pointer("/scope/sharedGroup").is_none()
                && lim.pointer("/scope/tier").is_none();

            let Some(amount) = lim.get("amount").and_then(Value::as_object) else {
                continue;
            };
            let used_pct = amount
                .get("usedFraction")
                .and_then(Value::as_f64)
                .map(|f| (f * 100.0).clamp(0.0, 100.0))
                .or_else(|| {
                    let used = amount.get("used").and_then(Value::as_f64)?;
                    let limit = amount.get("limit").and_then(Value::as_f64)?;
                    (limit > 0.0).then(|| (used / limit * 100.0).clamp(0.0, 100.0))
                })
                .or_else(|| {
                    let unit = amount.get("unit").and_then(Value::as_str)?;
                    if unit.eq_ignore_ascii_case("percent") {
                        amount
                            .get("used")
                            .and_then(Value::as_f64)
                            .map(|v| v.clamp(0.0, 100.0))
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    amount
                        .get("remainingFraction")
                        .and_then(Value::as_f64)
                        .map(|f| ((1.0 - f) * 100.0).clamp(0.0, 100.0))
                });

            let tone = match status {
                Some("exhausted") => {
                    lyrel_protocol::session::providers_usage::ProviderUsageTone::Danger
                }
                Some("warning") => {
                    lyrel_protocol::session::providers_usage::ProviderUsageTone::Warning
                }
                _ => used_pct
                    .map(tone_for_used_pct)
                    .unwrap_or(lyrel_protocol::session::providers_usage::ProviderUsageTone::Ok),
            };

            let mut pushed_balance = false;
            if let Some(unit_str) = amount.get("unit").and_then(Value::as_str) {
                let unit = match unit_str.to_ascii_lowercase().as_str() {
                    "usd" => Some(ProviderUsageUnit::Usd),
                    "credits" => Some(ProviderUsageUnit::Credits),
                    "requests" => Some(ProviderUsageUnit::Requests),
                    "tokens" => Some(ProviderUsageUnit::Tokens),
                    _ => None,
                };
                if let Some(u) = unit {
                    let used = amount.get("used").and_then(Value::as_f64);
                    let limit = amount.get("limit").and_then(Value::as_f64);
                    let remaining = amount.get("remaining").and_then(Value::as_f64).or_else(|| {
                        match (used, limit) {
                            (Some(us), Some(li)) => Some((li - us).max(0.0)),
                            _ => None,
                        }
                    });
                    if used.is_some() || limit.is_some() || remaining.is_some() {
                        balances.push(ProviderUsageBalance {
                            id: unique_id(raw_id.clone(), &mut balance_ids),
                            label: label.clone(),
                            short_label: None,
                            used,
                            remaining,
                            limit,
                            unit: u,
                            resets_at: resets_at.clone(),
                            tone: Some(tone),
                        });
                        pushed_balance = true;
                    }
                }
            }

            if let Some(pct) = used_pct {
                let win = ProviderUsageWindow {
                    id: raw_id.clone(),
                    label,
                    short_label: resolve_short_label(lim, duration_seconds),
                    summary: Some(is_summary),
                    used_pct: Some(pct),
                    remaining_pct: Some((100.0 - pct).clamp(0.0, 100.0)),
                    resets_at,
                    duration_seconds,
                    runs_out_at: None,
                    shortfall_pct: None,
                    tone: Some(tone),
                };
                if lim.get("window").is_some() || !pushed_balance {
                    let mut w = win;
                    w.id = unique_id(w.id, &mut window_ids);
                    windows.push(w);
                } else {
                    fallback_windows.push(win);
                }
            }
        }
    }

    if windows.is_empty() {
        for mut w in fallback_windows {
            w.id = unique_id(w.id, &mut window_ids);
            w.summary = Some(true);
            windows.push(w);
        }
    }
    if !windows.is_empty() && !windows.iter().any(|w| w.summary == Some(true)) {
        for w in windows.iter_mut().take(2) {
            w.summary = Some(true);
        }
    }

    AvailableUsageReport {
        plan_label,
        observed_at,
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}

fn map_omp_accounts(payload: &Value, now_ms: i64, store_identity: &str) -> Vec<MappedOmpAccount> {
    let ref_now_ms = payload
        .get("generatedAt")
        .and_then(Value::as_i64)
        .unwrap_or(now_ms);
    let mut out = Vec::new();
    let mut ordinals: HashMap<String, usize> = HashMap::new();
    let mut seen_seeds: HashMap<String, usize> = HashMap::new();

    if let Some(reports) = payload.get("reports").and_then(Value::as_array) {
        for report in reports {
            let provider = non_empty_str(report.get("provider"))
                .unwrap_or_else(|| "omp".to_owned())
                .to_ascii_lowercase();
            let meta = report.get("metadata");
            let first_scope = report
                .get("limits")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().find(|l| {
                        l.pointer("/scope/accountId").is_some()
                            || l.pointer("/scope/orgId").is_some()
                            || l.pointer("/scope/projectId").is_some()
                    })
                });
            let email = meta.and_then(|m| non_empty_str(m.get("email")));
            let account_id = meta
                .and_then(|m| non_empty_str(m.get("accountId")))
                .or_else(|| first_scope.and_then(|l| non_empty_str(l.pointer("/scope/accountId"))));
            let org_id = meta
                .and_then(|m| non_empty_str(m.get("orgId")))
                .or_else(|| first_scope.and_then(|l| non_empty_str(l.pointer("/scope/orgId"))));
            let org_name = meta.and_then(|m| non_empty_str(m.get("orgName")));
            let project_id = meta
                .and_then(|m| non_empty_str(m.get("projectId")))
                .or_else(|| first_scope.and_then(|l| non_empty_str(l.pointer("/scope/projectId"))));

            let ordinal = *ordinals.entry(provider.clone()).or_insert(0);
            *ordinals.get_mut(&provider).unwrap() += 1;
            let durable =
                email.is_some() || account_id.is_some() || org_id.is_some() || project_id.is_some();
            let base_seed = if durable {
                format!(
                    "{provider}|{}|{}|{}|{}",
                    account_id.as_deref().unwrap_or("").to_ascii_lowercase(),
                    org_id.as_deref().unwrap_or("").to_ascii_lowercase(),
                    project_id.as_deref().unwrap_or("").to_ascii_lowercase(),
                    email.as_deref().unwrap_or("").to_ascii_lowercase(),
                )
            } else {
                format!("{provider}|store:{store_identity}|slot:{ordinal}")
            };
            let seen = *seen_seeds.entry(base_seed.clone()).or_insert(0);
            *seen_seeds.get_mut(&base_seed).unwrap() += 1;
            let unique_seed = if seen == 0 {
                base_seed
            } else {
                format!("{base_seed}#{seen}")
            };
            let account_key = format!(
                "{}.{}",
                provider_slug(&provider),
                sha256_hex_prefix(unique_seed.as_bytes(), 8)
            );
            let prov_name = format_provider_name(&provider);
            let primary = email.or(org_name).or(account_id).or(project_id);
            let label = match primary {
                Some(p) => format!("{prov_name} · {p}"),
                None => prov_name,
            };
            out.push(MappedOmpAccount {
                account_key,
                label,
                report: UsageReport::Available(map_single_omp_report(report, ref_now_ms)),
            });
        }
    }

    if let Some(without) = payload
        .get("accountsWithoutUsage")
        .and_then(Value::as_array)
    {
        for item in without {
            if item.get("type").and_then(Value::as_str) != Some("oauth") {
                continue;
            }
            let problem = if let Some(status) =
                item.get("usageAuthRejected").and_then(Value::as_u64)
                && matches!(status, 401 | 403)
            {
                Some(UsageProblem::Rejected {
                    status: status as u16,
                    refreshed_by: Some("omp".to_owned()),
                })
            } else if let Some(exp_ms) = item.get("expires").and_then(Value::as_i64)
                && exp_ms <= ref_now_ms
            {
                Some(UsageProblem::Expired {
                    expires_at: format_iso_ms(exp_ms),
                    refreshed_by: Some("omp".to_owned()),
                })
            } else {
                None
            };
            let Some(problem) = problem else { continue };
            let provider = non_empty_str(item.get("provider"))
                .unwrap_or_else(|| "omp".to_owned())
                .to_ascii_lowercase();
            let primary = non_empty_str(item.get("email"))
                .or_else(|| non_empty_str(item.get("orgName")))
                .or_else(|| non_empty_str(item.get("accountId")))
                .or_else(|| non_empty_str(item.get("projectId")));
            let ordinal = *ordinals.entry(provider.clone()).or_insert(0);
            *ordinals.get_mut(&provider).unwrap() += 1;
            let seed = format!(
                "{provider}|unreported|{}|{ordinal}",
                primary.as_deref().unwrap_or("")
            );
            let account_key = format!(
                "{}.{}",
                provider_slug(&provider),
                sha256_hex_prefix(seed.as_bytes(), 8)
            );
            let prov_name = format_provider_name(&provider);
            let label = match primary {
                Some(p) => format!("{prov_name} · {p}"),
                None => prov_name,
            };
            out.push(MappedOmpAccount {
                account_key,
                label,
                report: UsageReport::Unavailable { problem },
            });
        }
    }

    out
}

fn parse_omp_payload(payload: &Value, now_ms: i64) -> UsageReport {
    let accounts = map_omp_accounts(payload, now_ms, "omp");
    if let Some(first) = accounts.into_iter().next() {
        return first.report;
    }
    UsageReport::Unavailable {
        problem: UsageProblem::NoQuota {
            detail: "OMP reported no accounts with usage data.".to_owned(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_real_omp_kimi_payload_with_epoch_ms_resets_and_duration_ms() {
        let payload = json!({
            "generatedAt": 1798700189644i64,
            "reports": [
                {
                    "provider": "kimi-code",
                    "fetchedAt": 1798700188620i64,
                    "limits": [
                        {
                            "id": "kimi-code:0",
                            "label": "Weekly limit",
                            "scope": {
                                "provider": "kimi-code",
                                "accountId": "cnnakl4udu69665jabag",
                                "windowId": "7d",
                                "shared": true
                            },
                            "window": {
                                "id": "7d",
                                "label": "7 Day",
                                "resetsAt": 1798720156952i64
                            },
                            "amount": {
                                "unit": "unknown",
                                "limit": 100,
                                "used": 0,
                                "remaining": 100,
                                "usedFraction": 0,
                                "remainingFraction": 1
                            },
                            "status": "ok"
                        },
                        {
                            "id": "kimi-code:1",
                            "label": "5h limit",
                            "scope": {
                                "provider": "kimi-code",
                                "accountId": "cnnakl4udu69665jabag",
                                "windowId": "5h",
                                "shared": true
                            },
                            "window": {
                                "id": "5h",
                                "label": "5h limit",
                                "durationMs": 18000000,
                                "resetsAt": 1798702156952i64
                            },
                            "amount": {
                                "unit": "unknown",
                                "limit": 100,
                                "used": 0,
                                "remaining": 100,
                                "usedFraction": 0,
                                "remainingFraction": 1
                            },
                            "status": "ok"
                        }
                    ]
                }
            ],
            "accountsWithoutUsage": []
        });

        let mapped = map_omp_accounts(&payload, 1798700189644i64, "omp");
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[0].label, "Kimi · cnnakl4udu69665jabag");
        assert!(mapped[0].account_key.starts_with("kimi-code."));

        match &mapped[0].report {
            UsageReport::Available(avail) => {
                assert_eq!(
                    avail.observed_at.as_deref(),
                    Some(format_iso_ms(1798700188620i64).as_str())
                );
                assert_eq!(avail.windows.len(), 2);
                assert_eq!(avail.windows[0].short_label.as_deref(), Some("wk"));
                assert_eq!(
                    avail.windows[0].resets_at.as_deref(),
                    Some(format_iso_ms(1798720156952i64).as_str())
                );
                assert_eq!(avail.windows[1].short_label.as_deref(), Some("5h"));
                assert_eq!(avail.windows[1].duration_seconds, Some(18_000));
                assert_eq!(
                    avail.windows[1].resets_at.as_deref(),
                    Some(format_iso_ms(1798702156952i64).as_str())
                );
            }
            other => panic!("expected Available, got {other:?}"),
        }
    }
}
