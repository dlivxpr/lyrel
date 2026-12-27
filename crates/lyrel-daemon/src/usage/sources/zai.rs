//! Built-in read-only **Usage source** for `zai` (`api.z.ai/api/biz/subscription/list`).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageDetail, UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSource, format_iso_ms, redact_secrets, sha256_hex_prefix,
};

/// Canonical default Z.AI API base URL.
pub const DEFAULT_ZAI_BASE_URL: &str = "https://api.z.ai";

/// Read-only Z.AI subscription usage adapter.
pub struct ZaiUsageSource;

impl UsageSource for ZaiUsageSource {
    fn id(&self) -> &'static str {
        "zai"
    }

    fn label(&self) -> &'static str {
        "Z.AI"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["zai", "glm"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();
        let mut seen = HashSet::new();

        for env_key in ["Z_AI_API_KEY", "ZAI_API_KEY", "GLM_API_KEY"] {
            if let Some(key) = scope.env(env_key) {
                let hash = sha256_hex_prefix(key.as_bytes(), 8);
                if seen.insert(hash.clone()) {
                    let locator = format!("zai-env:{hash}");
                    result.accounts.push(UsageAccountRef::with_token(
                        locator.clone(),
                        Some("Z.AI API".to_owned()),
                        locator,
                        key,
                    ));
                }
            }
        }

        if let Some(cfg_home) = scope.config_home() {
            let path = cfg_home.join("glm-acp-agent").join("credentials.json");
            if path.exists()
                && let Some(acc) = read_zai_credentials(&path)
                && let Some(tok) = acc.secret("token")
            {
                let hash = sha256_hex_prefix(tok.as_bytes(), 8);
                if seen.insert(hash) {
                    result.accounts.push(acc);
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
                        detail: "Missing Z.AI API key.".to_owned(),
                    },
                };
            };
            let secrets = account.secret_values();
            let base = ctx.base_url("zai", DEFAULT_ZAI_BASE_URL);
            let req = UsageHttpRequest::get(format!("{base}/api/biz/subscription/list"))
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
                    error: format!("Z.AI usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Z.AI usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            if payload.get("success").and_then(Value::as_bool) == Some(false) {
                let code = payload.get("code").and_then(Value::as_u64);
                if let Some(status @ (401 | 403)) = code {
                    return UsageReport::Unavailable {
                        problem: UsageProblem::Rejected {
                            status: status as u16,
                            refreshed_by: None,
                        },
                    };
                }
                let detail = payload
                    .get("msg")
                    .or_else(|| payload.get("message"))
                    .and_then(Value::as_str)
                    .map(|m| redact_secrets(m, &secrets))
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "Z.AI subscription query failed.".to_owned());
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota { detail },
                };
            }

            match parse_zai_payload(&payload, ctx.now_ms) {
                Some(report) => UsageReport::Available(report),
                None => UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "No active Z.AI subscriptions found.".to_owned(),
                    },
                },
            }
        })
    }
}

fn read_zai_credentials(path: &Path) -> Option<UsageAccountRef> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    let key = json
        .get("z_ai_api_key")
        .or_else(|| json.get("api_key"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let locator = format!(
        "zai-file:{}",
        sha256_hex_prefix(canonical.to_string_lossy().as_bytes(), 8)
    );
    Some(UsageAccountRef::with_token(
        locator.clone(),
        Some("Z.AI".to_owned()),
        locator,
        key,
    ))
}

fn parse_zai_payload(payload: &Value, now_ms: i64) -> Option<AvailableUsageReport> {
    let first = payload.get("data").and_then(Value::as_array)?.first()?;
    let plan_label = first
        .get("productName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let mut details = Vec::new();
    if let Some(status) = first
        .get("status")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        details.push(ProviderUsageDetail {
            id: "status".to_owned(),
            label: "Status".to_owned(),
            value: status.to_owned(),
            tone: None,
        });
    }
    if let Some(valid) = first.get("valid").and_then(Value::as_bool) {
        details.push(ProviderUsageDetail {
            id: "valid".to_owned(),
            label: "Valid".to_owned(),
            value: valid.to_string(),
            tone: None,
        });
    }
    if let Some(purchase_time) = first
        .get("purchaseTime")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        details.push(ProviderUsageDetail {
            id: "purchase_time".to_owned(),
            label: "Purchased".to_owned(),
            value: purchase_time.to_owned(),
            tone: None,
        });
    }

    Some(AvailableUsageReport {
        plan_label,
        observed_at: Some(format_iso_ms(now_ms)),
        windows: Vec::new(),
        balances: None,
        details: (!details.is_empty()).then_some(details),
    })
}
