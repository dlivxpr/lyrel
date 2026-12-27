//! Built-in read-only **Usage source** for `kimi` (`api.kimi.com` / `api.kimi.ai`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageDetail, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical global Kimi Coding API base URL (`.com`).
pub const DEFAULT_KIMI_COM_BASE_URL: &str = "https://api.kimi.com";

/// Canonical international Kimi Coding API base URL (`.ai`).
pub const DEFAULT_KIMI_AI_BASE_URL: &str = "https://api.kimi.ai";

/// Read-only Kimi CLI usage adapter.
pub struct KimiUsageSource;

impl UsageSource for KimiUsageSource {
    fn id(&self) -> &'static str {
        "kimi"
    }

    fn label(&self) -> &'static str {
        "Kimi"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["kimi"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let mut seen = HashSet::new();

        for env_key in ["KIMI_TOKEN", "KIMI_API_KEY"] {
            if let Some(tok) = scope.env(env_key) {
                let (region, base_url) = resolve_kimi_region(
                    scope.env("KIMI_REGION"),
                    scope.env("KIMI_BASE_URL"),
                    "com",
                );
                let hash = sha256_hex_prefix(format!("{region}:{tok}").as_bytes(), 8);
                if seen.insert(hash.clone()) {
                    let locator = format!("kimi-env:{region}:{hash}");
                    let mut credentials = BTreeMap::new();
                    credentials.insert("token".to_owned(), UsageSecret::new(tok));
                    credentials.insert("region".to_owned(), UsageSecret::new(region));
                    credentials.insert("base_url".to_owned(), UsageSecret::new(base_url));
                    result.accounts.push(UsageAccountRef {
                        account_key: locator.clone(),
                        label: Some(format!("Kimi (.{region})")),
                        locator_key: locator,
                        credentials,
                    });
                }
            }
        }

        let mut dirs = Vec::new();
        if let Some(kimi_home) = scope.env("KIMI_CODE_HOME") {
            dirs.push(PathBuf::from(kimi_home));
        }
        if let Some(home) = &scope.home_dir {
            dirs.push(home.join(".kimi-code"));
            dirs.push(home.join(".kimi"));
        }

        // Collect all candidate credential files across Kimi directories, preferring the latest
        // `expires_at` when multiple files are present.
        let mut best: Option<(i64, UsageAccountRef)> = None;
        for dir in dirs {
            let cred_dir = dir.join("credentials");
            let Ok(entries) = fs::read_dir(&cred_dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name != "kimi-code.json"
                    && !(name.starts_with("kimi-code-env-") && name.ends_with(".json"))
                {
                    continue;
                }
                if let Some((exp_ms, acc)) = read_kimi_credential_file(&path) {
                    let should_replace = match &best {
                        None => true,
                        Some((best_exp, _)) => exp_ms > *best_exp,
                    };
                    if should_replace {
                        best = Some((exp_ms, acc));
                    }
                }
            }
        }

        if let Some((_, acc)) = best {
            let region = acc.secret("region").unwrap_or("com");
            let tok = acc.secret("token").unwrap_or("");
            let hash = sha256_hex_prefix(format!("{region}:{tok}").as_bytes(), 8);
            if seen.insert(hash) {
                result.accounts.push(acc);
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
                        detail: "Missing Kimi credential.".to_owned(),
                    },
                };
            };
            if let Some(exp_ms) = account
                .secret("expires_at_ms")
                .and_then(|s| s.parse::<i64>().ok())
                && exp_ms <= ctx.now_ms
            {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Expired {
                        expires_at: format_iso_ms(exp_ms),
                        refreshed_by: Some("kimi".to_owned()),
                    },
                };
            }

            let secrets = account.secret_values();
            let region = account.secret("region").unwrap_or("com");
            let default_base = account.secret("base_url").unwrap_or_else(|| {
                if region == "ai" {
                    DEFAULT_KIMI_AI_BASE_URL
                } else {
                    DEFAULT_KIMI_COM_BASE_URL
                }
            });
            let base = ctx.base_url("kimi", default_base);
            let req = UsageHttpRequest::get(format!("{base}/coding/v1/usages"))
                .header("Authorization", format!("Bearer {token}"))
                .header("Accept", "application/json")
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

            if matches!(resp.status, 401 | 403) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::Rejected {
                        status: resp.status,
                        refreshed_by: Some("kimi".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Kimi usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Kimi usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            match parse_kimi_payload(&payload, region, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Kimi response contained no quota windows.".to_owned(),
                    },
                },
            }
        })
    }
}

fn resolve_kimi_region(
    region_hint: Option<&str>,
    url_hint: Option<&str>,
    default_region: &str,
) -> (&'static str, &'static str) {
    if let Some(u) = url_hint {
        let lower = u.to_ascii_lowercase();
        if lower.contains("kimi.ai") {
            return ("ai", DEFAULT_KIMI_AI_BASE_URL);
        }
        if lower.contains("kimi.com") {
            return ("com", DEFAULT_KIMI_COM_BASE_URL);
        }
    }
    let region = region_hint
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| default_region.to_owned());
    if region == "ai" || region == ".ai" || region == "global" {
        ("ai", DEFAULT_KIMI_AI_BASE_URL)
    } else {
        ("com", DEFAULT_KIMI_COM_BASE_URL)
    }
}

fn normalize_epoch_ms(raw: i64) -> i64 {
    if raw > 0 && raw < 1_000_000_000_000 {
        raw.saturating_mul(1_000)
    } else {
        raw
    }
}

fn read_kimi_credential_file(path: &Path) -> Option<(i64, UsageAccountRef)> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let token = json
        .get("access_token")
        .or_else(|| json.get("accessToken"))
        .or_else(|| json.get("token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let (region, base_url) = resolve_kimi_region(
        json.get("region").and_then(Value::as_str),
        json.get("base_url")
            .or_else(|| json.get("baseUrl"))
            .or_else(|| json.get("api_base"))
            .and_then(Value::as_str),
        "com",
    );
    let exp_ms = json
        .get("expires_at")
        .or_else(|| json.get("expiresAt"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .map(normalize_epoch_ms);

    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "kimi-file:{region}:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    credentials.insert("region".to_owned(), UsageSecret::new(region));
    credentials.insert("base_url".to_owned(), UsageSecret::new(base_url));
    if let Some(ms) = exp_ms {
        credentials.insert("expires_at_ms".to_owned(), UsageSecret::new(ms.to_string()));
    }

    let sort_key = exp_ms.unwrap_or(0);
    Some((
        sort_key,
        UsageAccountRef {
            account_key: locator.clone(),
            label: Some(format!("Kimi (.{region})")),
            locator_key: locator,
            credentials,
        },
    ))
}

fn parse_reset_time(node: &Value) -> Option<String> {
    for key in ["resetTime", "resetAt", "reset_time", "reset_at"] {
        if let Some(v) = node.get(key) {
            if let Some(s) = v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_owned());
            }
            if let Some(ts) = v.as_i64().filter(|n| *n > 0) {
                return Some(format_iso_ms(normalize_epoch_ms(ts)));
            }
        }
    }
    None
}

fn parse_duration_seconds(window_meta: &Value) -> Option<u64> {
    let duration = window_meta.get("duration").and_then(Value::as_u64)?;
    let unit = window_meta
        .get("timeUnit")
        .or_else(|| window_meta.get("time_unit"))
        .and_then(Value::as_str)?
        .to_ascii_lowercase();
    let mult = if unit.contains("day") {
        86_400
    } else if unit.contains("hour") {
        3_600
    } else if unit.contains("minute") || unit.contains("min") {
        60
    } else if unit.contains("second") || unit.contains("sec") {
        1
    } else {
        return None;
    };
    Some(duration.saturating_mul(mult))
}

fn parse_kimi_window(
    node: &Value,
    window_meta: Option<&Value>,
    id: String,
    fallback_label: &str,
    summary: bool,
) -> Option<ProviderUsageWindow> {
    let limit = node.get("limit").and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    let used = node.get("used").and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    let remaining = node.get("remaining").and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    });
    let used_pct = match (used, remaining, limit) {
        (Some(u), _, Some(l)) if l > 0.0 => Some(u / l * 100.0),
        (_, Some(r), Some(l)) if l > 0.0 => Some((l - r) / l * 100.0),
        _ => node
            .get("usedPercent")
            .or_else(|| node.get("used_percent"))
            .or_else(|| node.get("percent"))
            .and_then(Value::as_f64),
    }?
    .clamp(0.0, 100.0);

    let duration_seconds = window_meta.and_then(parse_duration_seconds);
    let short_label = match duration_seconds {
        Some(secs) if secs % 86_400 == 0 && secs >= 86_400 => {
            let days = secs / 86_400;
            if days == 7 {
                Some("wk".to_owned())
            } else {
                Some(format!("{days}d"))
            }
        }
        Some(secs) if secs % 3_600 == 0 && secs >= 3_600 => Some(format!("{}h", secs / 3_600)),
        Some(secs) if secs >= 60 => Some(format!("{}m", secs / 60)),
        _ => None,
    };

    let resets_at = parse_reset_time(node).or_else(|| window_meta.and_then(parse_reset_time));

    Some(ProviderUsageWindow {
        id,
        label: fallback_label.to_owned(),
        short_label,
        summary: Some(summary),
        used_pct: Some(used_pct),
        remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
        resets_at,
        duration_seconds,
        runs_out_at: None,
        shortfall_pct: None,
        tone: Some(tone_for_used_pct(used_pct)),
    })
}

fn parse_kimi_payload(payload: &Value, region: &str, now_ms: i64) -> Option<AvailableUsageReport> {
    let mut windows = Vec::new();
    if let Some(usage) = payload.get("usage").filter(|v| v.is_object())
        && let Some(w) = parse_kimi_window(usage, None, "usage".to_owned(), "Usage", true)
    {
        windows.push(w);
    }

    if let Some(limits) = payload.get("limits").and_then(Value::as_array) {
        for (idx, item) in limits.iter().enumerate() {
            let detail = item.get("detail").unwrap_or(item);
            let meta = item.get("window");
            let label = item
                .get("name")
                .or_else(|| item.get("label"))
                .and_then(Value::as_str)
                .unwrap_or("Limit");
            let id = format!("limit_{idx}");
            if let Some(w) = parse_kimi_window(detail, meta, id, label, windows.len() < 2) {
                windows.push(w);
            }
        }
    }

    if windows.is_empty() {
        return None;
    }

    Some(AvailableUsageReport {
        plan_label: payload
            .get("plan")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: Some(vec![ProviderUsageDetail {
            id: "region".to_owned(),
            label: "Region".to_owned(),
            value: format!(".{region}"),
            tone: None,
        }]),
    })
}
