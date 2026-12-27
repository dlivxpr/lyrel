//! Built-in read-only **Usage source** for `openrouter-host`.
//!
//! Uses the exact ID `"openrouter-host"` to avoid colliding with a future third-party
//! `"openrouter"` plugin (Slice 8). Preserves full USD precision (including `< $1` balances).

use std::collections::BTreeMap;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageUnit, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix,
};

/// Canonical default OpenRouter API base URL.
pub const DEFAULT_OPENROUTER_BASE_URL: &str = "https://openrouter.ai";

/// Read-only OpenRouter host-level usage adapter.
pub struct OpenRouterHostUsageSource;

impl UsageSource for OpenRouterHostUsageSource {
    fn id(&self) -> &'static str {
        "openrouter-host"
    }

    fn label(&self) -> &'static str {
        "OpenRouter"
    }

    fn icon(&self) -> &'static str {
        "openrouter"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["openrouter"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        if let Some(key) = scope.env("OPENROUTER_API_KEY") {
            let locator = format!("openrouter-key:{}", sha256_hex_prefix(key.as_bytes(), 8));
            let mut credentials = BTreeMap::new();
            credentials.insert("token".to_owned(), UsageSecret::new(key));
            credentials.insert("meter".to_owned(), UsageSecret::new("key"));
            result.accounts.push(UsageAccountRef {
                account_key: locator.clone(),
                label: Some("OpenRouter API Key".to_owned()),
                locator_key: locator,
                credentials,
            });
        }
        if let Some(key) = scope.env("OPENROUTER_MANAGEMENT_KEY") {
            let locator = format!(
                "openrouter-credits:{}",
                sha256_hex_prefix(key.as_bytes(), 8)
            );
            let mut credentials = BTreeMap::new();
            credentials.insert("token".to_owned(), UsageSecret::new(key));
            credentials.insert("meter".to_owned(), UsageSecret::new("credits"));
            result.accounts.push(UsageAccountRef {
                account_key: locator.clone(),
                label: Some("OpenRouter Credits".to_owned()),
                locator_key: locator,
                credentials,
            });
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
                        detail: "Missing OpenRouter API key.".to_owned(),
                    },
                };
            };
            let meter = account.secret("meter").unwrap_or("key");
            let secrets = account.secret_values();
            let base = ctx.base_url("openrouter-host", DEFAULT_OPENROUTER_BASE_URL);
            let path = if meter == "credits" {
                "/api/v1/credits"
            } else {
                "/api/v1/key"
            };
            let req = UsageHttpRequest::get(format!("{base}{path}"))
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
                        refreshed_by: None,
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("OpenRouter usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "OpenRouter usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            let data = payload.get("data").unwrap_or(&payload);
            let report = if meter == "credits" {
                parse_credits_response(data, ctx.now_ms)
            } else {
                parse_key_response(data, ctx.now_ms)
            };
            UsageReport::Available(report)
        })
    }
}

fn round_usd_4(value: f64) -> f64 {
    (value * 10_000.0).round() / 10_000.0
}

fn parse_key_response(data: &Value, now_ms: i64) -> AvailableUsageReport {
    let mut balances = Vec::new();
    for (field, id, label, short_label) in [
        ("usage_daily", "daily", "Today", "today"),
        ("usage_weekly", "weekly", "Weekly", "wk"),
        ("usage_monthly", "monthly", "Monthly", "mo"),
    ] {
        if let Some(used) = data.get(field).and_then(Value::as_f64) {
            balances.push(ProviderUsageBalance {
                id: id.to_owned(),
                label: label.to_owned(),
                short_label: Some(short_label.to_owned()),
                used: Some(round_usd_4(used)),
                remaining: None,
                limit: None,
                unit: ProviderUsageUnit::Usd,
                resets_at: None,
                tone: None,
            });
        }
    }
    AvailableUsageReport {
        plan_label: data
            .get("label")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        observed_at: Some(format_iso_ms(now_ms)),
        windows: Vec::new(),
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}

fn parse_credits_response(data: &Value, now_ms: i64) -> AvailableUsageReport {
    let total_credits = data.get("total_credits").and_then(Value::as_f64);
    let total_usage = data.get("total_usage").and_then(Value::as_f64);
    let remaining = match (total_credits, total_usage) {
        (Some(c), Some(u)) => Some(round_usd_4((c - u).max(0.0))),
        _ => None,
    };
    let mut balances = Vec::new();
    if total_credits.is_some() || total_usage.is_some() {
        balances.push(ProviderUsageBalance {
            id: "credits".to_owned(),
            label: "Credits".to_owned(),
            short_label: Some("cr".to_owned()),
            used: total_usage.map(round_usd_4),
            remaining,
            limit: total_credits.map(round_usd_4),
            unit: ProviderUsageUnit::Usd,
            resets_at: None,
            tone: None,
        });
    }
    AvailableUsageReport {
        plan_label: None,
        observed_at: Some(format_iso_ms(now_ms)),
        windows: Vec::new(),
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}
