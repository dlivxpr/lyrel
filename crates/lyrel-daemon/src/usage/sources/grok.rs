//! Built-in read-only **Usage source** for `grok` (`cli-chat-proxy.grok.com/v1/billing`).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageDetail, ProviderUsageUnit,
    ProviderUsageWindow, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default Grok billing base URL.
pub const DEFAULT_GROK_BASE_URL: &str = "https://cli-chat-proxy.grok.com";

const XAI_NESTED_PREFIX: &str = "https://auth.x.ai::";

/// Read-only Grok CLI usage adapter.
pub struct GrokUsageSource;

impl UsageSource for GrokUsageSource {
    fn id(&self) -> &'static str {
        "grok"
    }

    fn label(&self) -> &'static str {
        "Grok"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["grok"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let mut seen = HashSet::new();

        for env_key in ["GROK_API_KEY", "GROK_TOKEN"] {
            if let Some(tok) = scope.env(env_key) {
                let hash = sha256_hex_prefix(tok.as_bytes(), 8);
                if seen.insert(hash.clone()) {
                    let locator = format!("grok-env:{hash}");
                    result.accounts.push(UsageAccountRef::with_token(
                        locator.clone(),
                        Some("Grok API".to_owned()),
                        locator,
                        tok,
                    ));
                }
            }
        }

        if let Some(home) = &scope.home_dir {
            let auth_path = home.join(".grok").join("auth.json");
            if auth_path.exists() {
                for acc in read_grok_auth_json(&auth_path) {
                    if let Some(tok) = acc.secret("token") {
                        let hash = sha256_hex_prefix(tok.as_bytes(), 8);
                        if seen.insert(hash) {
                            result.accounts.push(acc);
                        }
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
                        detail: "Missing Grok credential.".to_owned(),
                    },
                };
            };
            let secrets = account.secret_values();
            let base = ctx.base_url("grok", DEFAULT_GROK_BASE_URL);
            let req = UsageHttpRequest::get(format!("{base}/v1/billing?format=credits"))
                .header("Authorization", format!("Bearer {token}"))
                .header("X-XAI-Token-Auth", "xai-grok-cli")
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
                        refreshed_by: Some("grok".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Grok usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Grok usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            match parse_grok_payload(&payload, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Grok billing response contained no credit usage data.".to_owned(),
                    },
                },
            }
        })
    }
}

fn read_grok_auth_json(path: &Path) -> Vec<UsageAccountRef> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(json) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(obj) = json.as_object() else {
        return Vec::new();
    };

    let mut accounts = Vec::new();
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let file_hash = sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 6);

    if let Some(tok) = obj
        .get("access_token")
        .or_else(|| obj.get("accessToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let locator = format!("grok-auth:{file_hash}");
        accounts.push(UsageAccountRef::with_token(
            locator.clone(),
            Some("Grok CLI".to_owned()),
            locator,
            tok,
        ));
    }

    for (key, value) in obj {
        if !key.starts_with(XAI_NESTED_PREFIX) {
            continue;
        }
        let Some(tok) = value
            .get("key")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let suffix = sha256_hex_prefix(key.as_bytes(), 6);
        let locator = format!("grok-xai:{file_hash}:{suffix}");
        let label = key
            .strip_prefix(XAI_NESTED_PREFIX)
            .filter(|s| !s.is_empty())
            .map(|s| format!("Grok ({s})"));
        accounts.push(UsageAccountRef::with_token(
            locator.clone(),
            label,
            locator,
            tok,
        ));
    }

    accounts
}

fn parse_number(value: Option<&Value>) -> Option<f64> {
    let v = value?;
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        .filter(|n| n.is_finite())
}

fn parse_grok_payload(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let config = payload.get("config");
    let period = config.and_then(|c| c.get("currentPeriod"));
    let period_type = period
        .and_then(|p| p.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let resets_at = period
        .and_then(|p| p.get("end"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let limit = parse_number(config.and_then(|c| c.pointer("/monthlyLimit/val")))
        .or_else(|| parse_number(config.and_then(|c| c.get("monthlyLimit"))));
    let used = parse_number(config.and_then(|c| c.pointer("/used/val")))
        .or_else(|| parse_number(config.and_then(|c| c.get("used"))))
        .or_else(|| parse_number(payload.pointer("/usage/creditUsage")));

    let used_pct = parse_number(config.and_then(|c| c.get("creditUsagePercent")))
        .or(match (used, limit) {
            (Some(u), Some(l)) if l > 0.0 => Some(u / l * 100.0),
            _ => None,
        })
        .map(|p| p.clamp(0.0, 100.0));

    let mut windows = Vec::new();
    if let Some(pct) = used_pct {
        let (label, short_label) = match period_type.map(str::to_ascii_lowercase).as_deref() {
            Some("weekly") | Some("week") => ("Weekly credits", "wk"),
            Some("daily") | Some("day") => ("Daily credits", "day"),
            _ => ("Monthly credits", "mo"),
        };
        windows.push(ProviderUsageWindow {
            id: "credits".to_owned(),
            label: label.to_owned(),
            short_label: Some(short_label.to_owned()),
            summary: Some(true),
            used_pct: Some(pct),
            remaining_pct: Some((100.0 - pct).clamp(0.0, 100.0)),
            resets_at: resets_at.clone(),
            duration_seconds: None,
            runs_out_at: None,
            shortfall_pct: None,
            tone: Some(tone_for_used_pct(pct)),
        });
    }

    let mut balances = Vec::new();
    if used.is_some() || limit.is_some() {
        let remaining = match (limit, used) {
            (Some(l), Some(u)) => Some((l - u).max(0.0)),
            _ => None,
        };
        balances.push(ProviderUsageBalance {
            id: "credits".to_owned(),
            label: "Credits".to_owned(),
            short_label: Some("cr".to_owned()),
            used,
            remaining,
            limit,
            unit: ProviderUsageUnit::Credits,
            resets_at,
            tone: used_pct.map(tone_for_used_pct),
        });
    }

    if windows.is_empty() && balances.is_empty() {
        return None;
    }

    let mut details = Vec::new();
    if let Some(pt) = period_type {
        details.push(ProviderUsageDetail {
            id: "period".to_owned(),
            label: "Period".to_owned(),
            value: pt.to_owned(),
            tone: None,
        });
    }

    Some(AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: (!details.is_empty()).then_some(details),
    })
}
