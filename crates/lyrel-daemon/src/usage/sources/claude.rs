//! Built-in read-only **Usage source** for `claude` (Anthropic OAuth quota & profile).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageUnit, ProviderUsageWindow,
    UsageLoginErrorReport, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageLoginErrorEntry, UsageSecret, UsageSource, format_iso_ms, redact_secrets,
    sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default Anthropic API base URL.
pub const DEFAULT_CLAUDE_BASE_URL: &str = "https://api.anthropic.com";

const ANTHROPIC_BETA_HEADER: &str = "oauth-2025-04-20";
const SUPPRESSING_ENV_VARS: [&str; 3] = [
    "CLAUDE_CODE_OAUTH_TOKEN",
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
];
const CLOUD_ENV_FLAGS: [&str; 3] = [
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

/// Read-only Anthropic Claude OAuth usage adapter.
pub struct ClaudeUsageSource;

impl UsageSource for ClaudeUsageSource {
    fn id(&self) -> &'static str {
        "claude"
    }

    fn label(&self) -> &'static str {
        "Claude"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["claude", "claude-code"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if is_env_suppressed(scope) {
            return result;
        }

        let mut seen_locators = std::collections::HashSet::new();

        // 1. $CLAUDE_CONFIG_DIR/.credentials.json or ~/.claude/.credentials.json
        let claude_dir = scope
            .env("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| scope.home_dir.as_ref().map(|h| h.join(".claude")));
        if let Some(dir) = claude_dir {
            let creds_path = dir.join(".credentials.json");
            if creds_path.exists() {
                match read_claude_credentials_file(&creds_path) {
                    Ok(Some(acc)) => {
                        if seen_locators.insert(acc.locator_key.clone()) {
                            result.accounts.push(acc);
                        }
                    }
                    Ok(None) => {}
                    Err(msg) => result.login_errors.push(UsageLoginErrorEntry {
                        harness: "claude-credentials".to_owned(),
                        report: UsageLoginErrorReport::Error {
                            error: msg,
                            retry_at: None,
                        },
                    }),
                }
            }
        }

        // 2. Pi auth.json fallback ($PI_CODING_AGENT_DIR/auth.json or ~/.pi/agent/auth.json)
        let pi_dir = scope
            .env("PI_CODING_AGENT_DIR")
            .map(PathBuf::from)
            .or_else(|| scope.home_dir.as_ref().map(|h| h.join(".pi").join("agent")));
        if let Some(dir) = pi_dir {
            let pi_auth = dir.join("auth.json");
            if pi_auth.exists() {
                match read_pi_anthropic_auth(&pi_auth) {
                    Ok(Some(acc)) => {
                        if seen_locators.insert(acc.locator_key.clone()) {
                            result.accounts.push(acc);
                        }
                    }
                    Ok(None) => {}
                    Err(msg) => result.login_errors.push(UsageLoginErrorEntry {
                        harness: "pi-auth".to_owned(),
                        report: UsageLoginErrorReport::Error {
                            error: msg,
                            retry_at: None,
                        },
                    }),
                }
            }
        }

        result
    }

    fn fetch<'a>(
        &'a self,
        account: &'a UsageAccountRef,
        ctx: &'a UsageFetchContext,
    ) -> UsageFuture<'a, UsageReport> {
        Box::pin(async move {
            let Some(token) = account.secret("token") else {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Missing Claude OAuth token.".to_owned(),
                    },
                };
            };
            let secrets = account.secret_values();

            // Check expiry if recorded in credential metadata.
            if let Some(exp_ms) = account
                .secret("expires_at_ms")
                .and_then(|s| s.parse::<i64>().ok())
                && exp_ms <= ctx.now_ms
            {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Expired {
                        expires_at: format_iso_ms(exp_ms),
                        refreshed_by: Some("claude".to_owned()),
                    },
                };
            }

            let base = ctx.base_url("claude", DEFAULT_CLAUDE_BASE_URL);
            let usage_url = format!("{base}/api/oauth/usage");
            let req = UsageHttpRequest::get(&usage_url)
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
                .header("anthropic-beta", ANTHROPIC_BETA_HEADER)
                .timeout(DEFAULT_HTTP_TIMEOUT);

            let resp = match ctx.http.send(req).await {
                Ok(r) => r,
                Err(err) => {
                    return UsageReport::Error {
                        error: redact_secrets(&err.sanitized_message(), &secrets),
                        retry_at: None,
                    };
                }
            };

            if resp.status == 429 {
                let retry_at_ms = ctx.rate_limiter.record_rate_limit(
                    &account.locator_key,
                    ctx.now_ms,
                    resp.header("retry-after"),
                );
                return UsageReport::Error {
                    error: "Rate limited by Claude.".to_owned(),
                    retry_at: Some(format_iso_ms(retry_at_ms)),
                };
            }

            if matches!(resp.status, 401 | 403) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Rejected {
                        status: resp.status,
                        refreshed_by: Some("claude".to_owned()),
                    },
                };
            }

            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Claude usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Claude usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            // Optional 24h-cached profile lookup for planLabel.
            let plan_label = fetch_profile_plan_label(base, token, account, ctx).await;
            let report = parse_claude_usage(&payload, plan_label, ctx.now_ms);
            UsageReport::Available(report)
        })
    }
}

fn is_env_suppressed(scope: &UsageDiscoveryScope) -> bool {
    if SUPPRESSING_ENV_VARS.iter().any(|k| scope.env(k).is_some()) {
        return true;
    }
    if CLOUD_ENV_FLAGS.iter().any(|k| scope.env_truthy(k)) {
        return true;
    }
    if let Some(base) = scope.env("ANTHROPIC_BASE_URL") {
        let normalized = base.trim_end_matches('/');
        if !normalized.eq_ignore_ascii_case(DEFAULT_CLAUDE_BASE_URL) {
            return true;
        }
    }
    false
}

fn read_claude_credentials_file(path: &Path) -> Result<Option<UsageAccountRef>, String> {
    let raw = fs::read_to_string(path).map_err(|_| "Cannot read Claude credentials file.")?;
    let json: Value =
        serde_json::from_str(&raw).map_err(|_| "Invalid JSON in Claude credentials file.")?;
    let oauth = json.get("claudeAiOauth").unwrap_or(&json);
    let Some(token) = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "claude-file:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    if let Some(exp) = oauth.get("expiresAt").and_then(Value::as_i64) {
        credentials.insert(
            "expires_at_ms".to_owned(),
            UsageSecret::new(exp.to_string()),
        );
    }
    let label = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("email"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Ok(Some(UsageAccountRef {
        account_key: locator.clone(),
        label,
        locator_key: locator,
        credentials,
    }))
}

fn read_pi_anthropic_auth(path: &Path) -> Result<Option<UsageAccountRef>, String> {
    let raw = fs::read_to_string(path).map_err(|_| "Cannot read Pi auth file.")?;
    let json: Value = serde_json::from_str(&raw).map_err(|_| "Invalid JSON in Pi auth file.")?;
    let Some(entry) = json.get("anthropic") else {
        return Ok(None);
    };
    let Some(token) = entry
        .get("access")
        .or_else(|| entry.get("accessToken"))
        .or_else(|| entry.get("key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(None);
    };
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "pi-anthropic:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    if let Some(exp) = entry.get("expires").and_then(Value::as_i64) {
        credentials.insert(
            "expires_at_ms".to_owned(),
            UsageSecret::new(exp.to_string()),
        );
    }
    Ok(Some(UsageAccountRef {
        account_key: locator.clone(),
        label: Some("Pi (Anthropic)".to_owned()),
        locator_key: locator,
        credentials,
    }))
}

async fn fetch_profile_plan_label(
    base: &str,
    token: &str,
    account: &UsageAccountRef,
    ctx: &UsageFetchContext,
) -> Option<String> {
    let cache_key = format!("claude-profile:{}", account.locator_key);
    if let Some(cached) = ctx.profile_cache.get(&cache_key, ctx.now_ms) {
        return cached;
    }
    let url = format!("{base}/api/oauth/profile");
    let req = UsageHttpRequest::get(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json")
        .header("anthropic-beta", ANTHROPIC_BETA_HEADER)
        .timeout(DEFAULT_HTTP_TIMEOUT);
    let plan = match ctx.http.send(req).await {
        Ok(resp) if (200..300).contains(&resp.status) => {
            let v: Value = resp.json().ok()?;
            v.pointer("/account/subscription_type")
                .or_else(|| v.pointer("/organization/organization_type"))
                .or_else(|| v.get("subscription_type"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        }
        _ => None,
    };
    ctx.profile_cache
        .insert(cache_key, ctx.now_ms, plan.clone());
    plan
}

fn parse_claude_usage(
    payload: &Value,
    plan_label: Option<String>,
    now_ms: i64,
) -> AvailableUsageReport {
    let mut windows = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();

    if let Some(w) = parse_window(
        payload.get("five_hour"),
        "five_hour",
        "5-hour",
        Some("5h"),
        true,
        Some(5 * 3600),
    ) {
        seen_ids.insert(w.id.clone());
        windows.push(w);
    }
    if let Some(w) = parse_window(
        payload.get("seven_day"),
        "seven_day",
        "Weekly",
        Some("wk"),
        true,
        Some(7 * 86400),
    ) {
        seen_ids.insert(w.id.clone());
        windows.push(w);
    }
    if let Some(w) = parse_window(
        payload.get("seven_day_opus"),
        "seven_day_opus",
        "Weekly (Opus)",
        Some("opus"),
        false,
        Some(7 * 86400),
    ) {
        seen_ids.insert(w.id.clone());
        windows.push(w);
    }
    if let Some(w) = parse_window(
        payload.get("seven_day_omelette"),
        "seven_day_omelette",
        "Weekly (Omelette)",
        Some("om"),
        false,
        Some(7 * 86400),
    ) {
        seen_ids.insert(w.id.clone());
        windows.push(w);
    }

    if let Some(limits) = payload.get("limits").and_then(Value::as_array) {
        for (idx, item) in limits.iter().enumerate() {
            if item.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                continue;
            }
            let id = item
                .get("id")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str)
                .map(|s| format!("weekly_scoped_{s}"))
                .unwrap_or_else(|| format!("weekly_scoped_{idx}"));
            if seen_ids.contains(&id) {
                continue;
            }
            let label = item
                .get("label")
                .or_else(|| item.get("model"))
                .and_then(Value::as_str)
                .unwrap_or("Scoped weekly");
            if let Some(w) = parse_window(Some(item), &id, label, None, false, Some(7 * 86400)) {
                seen_ids.insert(w.id.clone());
                windows.push(w);
            }
        }
    }

    let mut balances = Vec::new();
    if let Some(extra) = payload.get("extra_usage").filter(|v| v.is_object()) {
        let limit_usd = extra
            .get("monthly_limit")
            .and_then(Value::as_f64)
            .map(|cents| cents / 100.0);
        let used_usd = extra
            .get("used_credits")
            .and_then(Value::as_f64)
            .map(|cents| cents / 100.0);
        if limit_usd.is_some() || used_usd.is_some() {
            let remaining_usd = match (limit_usd, used_usd) {
                (Some(l), Some(u)) => Some((l - u).max(0.0)),
                _ => None,
            };
            balances.push(ProviderUsageBalance {
                id: "extra_usage".to_owned(),
                label: "Extra usage".to_owned(),
                short_label: Some("extra".to_owned()),
                used: used_usd,
                remaining: remaining_usd,
                limit: limit_usd,
                unit: ProviderUsageUnit::Usd,
                resets_at: None,
                tone: None,
            });
        }
    }

    AvailableUsageReport {
        plan_label,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}

fn parse_window(
    node: Option<&Value>,
    id: &str,
    label: &str,
    short_label: Option<&str>,
    summary: bool,
    duration_seconds: Option<u64>,
) -> Option<ProviderUsageWindow> {
    let obj = node?.as_object()?;
    let used_pct = obj
        .get("utilization")
        .or_else(|| obj.get("used_pct"))
        .or_else(|| obj.get("usedPct"))
        .and_then(Value::as_f64)
        .map(|v| v.clamp(0.0, 100.0))?;
    let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
    let resets_at = obj
        .get("resets_at")
        .or_else(|| obj.get("resetsAt"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(ProviderUsageWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        short_label: short_label.map(ToOwned::to_owned),
        summary: Some(summary),
        used_pct: Some(used_pct),
        remaining_pct: Some(remaining_pct),
        resets_at,
        duration_seconds,
        runs_out_at: None,
        shortfall_pct: None,
        tone: Some(tone_for_used_pct(used_pct)),
    })
}
