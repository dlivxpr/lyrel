//! Built-in read-only **Usage source** for `minimax` (`api.minimax.io` / `api.minimaxi.com`).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageTone, ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix,
};

/// Canonical global MiniMax API base URL.
pub const DEFAULT_MINIMAX_GLOBAL_BASE_URL: &str = "https://api.minimax.io";

/// Canonical CN MiniMax API base URL.
pub const DEFAULT_MINIMAX_CN_BASE_URL: &str = "https://api.minimaxi.com";

/// Read-only MiniMax token-plan usage adapter.
pub struct MiniMaxUsageSource;

impl UsageSource for MiniMaxUsageSource {
    fn id(&self) -> &'static str {
        "minimax"
    }

    fn label(&self) -> &'static str {
        "MiniMax"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["minimax"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let mut seen = HashSet::new();

        if let Some(key) = scope.env("MINIMAX_API_KEY") {
            let base_url = resolve_minimax_base_url(
                scope.env("MINIMAX_REGION"),
                scope.env("MINIMAX_BASE_URL"),
            );
            let hash = sha256_hex_prefix(format!("{base_url}:{key}").as_bytes(), 8);
            if seen.insert(hash.clone()) {
                let locator = format!("minimax-env:{hash}");
                let mut credentials = BTreeMap::new();
                credentials.insert("token".to_owned(), UsageSecret::new(key));
                credentials.insert("base_url".to_owned(), UsageSecret::new(base_url));
                result.accounts.push(UsageAccountRef {
                    account_key: locator.clone(),
                    label: Some("MiniMax API".to_owned()),
                    locator_key: locator,
                    credentials,
                });
            }
        }

        if let Some(home) = &scope.home_dir {
            let mmx_dir = home.join(".mmx");
            for file in ["credentials.json", "config.json"] {
                let path = mmx_dir.join(file);
                if path.exists()
                    && let Some(acc) = read_mmx_file(&path)
                {
                    let base_url = acc
                        .secret("base_url")
                        .unwrap_or(DEFAULT_MINIMAX_GLOBAL_BASE_URL);
                    let tok = acc.secret("token").unwrap_or("");
                    let hash = sha256_hex_prefix(format!("{base_url}:{tok}").as_bytes(), 8);
                    if seen.insert(hash) {
                        result.accounts.push(acc);
                    }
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
                        detail: "Missing MiniMax credential.".to_owned(),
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
                        refreshed_by: Some("mmx".to_owned()),
                    },
                };
            }

            let secrets = account.secret_values();
            let default_base = account
                .secret("base_url")
                .unwrap_or(DEFAULT_MINIMAX_GLOBAL_BASE_URL);
            let base = ctx.base_url("minimax", default_base);
            let req = UsageHttpRequest::get(format!("{base}/v1/token_plan/remains"))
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
                        refreshed_by: Some("mmx".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("MiniMax usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "MiniMax usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            if let Some(status_code) = payload
                .pointer("/base_resp/status_code")
                .and_then(Value::as_i64)
                && status_code != 0
            {
                let msg = payload
                    .pointer("/base_resp/status_msg")
                    .and_then(Value::as_str)
                    .map(|m| redact_secrets(m, &secrets))
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| format!("MiniMax status code {status_code}."));
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota { detail: msg },
                };
            }

            match parse_minimax_payload(&payload, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "MiniMax reported no active token plan windows.".to_owned(),
                    },
                },
            }
        })
    }
}

fn resolve_minimax_base_url(region: Option<&str>, base_override: Option<&str>) -> String {
    if let Some(raw) = base_override.map(str::trim).filter(|s| !s.is_empty()) {
        return raw.trim_end_matches('/').to_owned();
    }
    if region.is_some_and(|r| r.trim().eq_ignore_ascii_case("cn")) {
        DEFAULT_MINIMAX_CN_BASE_URL.to_owned()
    } else {
        DEFAULT_MINIMAX_GLOBAL_BASE_URL.to_owned()
    }
}

fn read_mmx_file(path: &Path) -> Option<UsageAccountRef> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let token = json
        .get("api_key")
        .or_else(|| json.pointer("/oauth/access_token"))
        .or_else(|| json.get("access_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let base_url = resolve_minimax_base_url(
        json.get("region").and_then(Value::as_str),
        json.get("base_url")
            .or_else(|| json.get("baseUrl"))
            .and_then(Value::as_str),
    );
    let exp_ms = json
        .pointer("/oauth/expires_at")
        .or_else(|| json.get("expires_at"))
        .and_then(Value::as_i64)
        .map(|raw_ts| {
            if raw_ts > 0 && raw_ts < 1_000_000_000_000 {
                raw_ts.saturating_mul(1_000)
            } else {
                raw_ts
            }
        });

    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "mmx:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    let mut credentials = BTreeMap::new();
    credentials.insert("token".to_owned(), UsageSecret::new(token));
    credentials.insert("base_url".to_owned(), UsageSecret::new(base_url));
    if let Some(ms) = exp_ms {
        credentials.insert("expires_at_ms".to_owned(), UsageSecret::new(ms.to_string()));
    }
    Some(UsageAccountRef {
        account_key: locator.clone(),
        label: Some("MiniMax".to_owned()),
        locator_key: locator,
        credentials,
    })
}

fn tone_from_minimax_status(status: Option<i64>) -> ProviderUsageTone {
    match status {
        Some(2) => ProviderUsageTone::Danger,
        Some(3) => ProviderUsageTone::Default,
        _ => ProviderUsageTone::Ok,
    }
}

fn parse_minimax_payload(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let items = payload.get("model_remains").and_then(Value::as_array)?;
    let mut windows = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let model = item
            .get("model_name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("MiniMax");

        if let (Some(total), Some(remains)) = (
            item.get("current_interval_total_count")
                .and_then(Value::as_f64),
            item.get("current_interval_usage_count")
                .and_then(Value::as_f64),
        ) && total > 0.0
        {
            let used_pct = ((total - remains) / total * 100.0).clamp(0.0, 100.0);
            let resets_at = item
                .get("end_time")
                .and_then(Value::as_i64)
                .filter(|t| *t > 0)
                .map(format_iso_ms);
            let status = item
                .get("current_interval_status")
                .or_else(|| item.get("status"))
                .and_then(Value::as_i64);
            windows.push(ProviderUsageWindow {
                id: format!("interval_{idx}"),
                label: format!("{model} 5h"),
                short_label: Some("5h".to_owned()),
                summary: Some(idx == 0),
                used_pct: Some(used_pct),
                remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
                resets_at,
                duration_seconds: Some(5 * 3_600),
                runs_out_at: None,
                shortfall_pct: None,
                tone: Some(tone_from_minimax_status(status)),
            });
        }

        if let (Some(total), Some(remains)) = (
            item.get("current_weekly_total_count")
                .and_then(Value::as_f64),
            item.get("current_weekly_usage_count")
                .and_then(Value::as_f64),
        ) && total > 0.0
        {
            let used_pct = ((total - remains) / total * 100.0).clamp(0.0, 100.0);
            let resets_at = item
                .get("weekly_end_time")
                .and_then(Value::as_i64)
                .filter(|t| *t > 0)
                .map(format_iso_ms);
            let status = item
                .get("current_weekly_status")
                .or_else(|| item.get("status"))
                .and_then(Value::as_i64);
            windows.push(ProviderUsageWindow {
                id: format!("weekly_{idx}"),
                label: format!("{model} Weekly"),
                short_label: Some("wk".to_owned()),
                summary: Some(idx == 0),
                used_pct: Some(used_pct),
                remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
                resets_at,
                duration_seconds: Some(7 * 86_400),
                runs_out_at: None,
                shortfall_pct: None,
                tone: Some(tone_from_minimax_status(status)),
            });
        }
    }

    if windows.is_empty() {
        return None;
    }

    Some(AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: None,
        details: None,
    })
}
