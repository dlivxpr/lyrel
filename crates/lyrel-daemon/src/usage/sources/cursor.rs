//! Built-in read-only **Usage source** for `cursor` (`DashboardService/GetCurrentPeriodUsage`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use lyrel_protocol::session::providers_usage::{
    AvailableUsageReport, ProviderUsageBalance, ProviderUsageUnit, ProviderUsageWindow,
    UsageProblem, UsageReport,
};
use serde_json::Value;

use crate::usage::http::{DEFAULT_HTTP_TIMEOUT, UsageHttpRequest};
use crate::usage::{
    UsageAccountRef, UsageDiscoveryResult, UsageDiscoveryScope, UsageFetchContext, UsageFuture,
    UsageSecret, UsageSource, format_iso_ms, read_sqlite_item_table_value, redact_secrets,
    sha256_hex_prefix, tone_for_used_pct,
};

/// Canonical default Cursor API base URL.
pub const DEFAULT_CURSOR_BASE_URL: &str = "https://api2.cursor.sh";

const ENCRYPTED_PREFIX: &str = "cursor-safe-storage:";
const TOKEN_ENV_VARS: [&str; 2] = ["CURSOR_ACCESS_TOKEN", "CURSOR_TOKEN"];

/// Read-only Cursor usage adapter.
pub struct CursorUsageSource;

impl UsageSource for CursorUsageSource {
    fn id(&self) -> &'static str {
        "cursor"
    }

    fn label(&self) -> &'static str {
        "Cursor"
    }

    fn provider_ids(&self) -> &'static [&'static str] {
        &["cursor"]
    }

    fn discover(&self, scope: &UsageDiscoveryScope) -> UsageDiscoveryResult {
        let mut result = UsageDiscoveryResult::default();

        // 1. Explicit env tokens
        for env_key in TOKEN_ENV_VARS {
            if let Some(tok) = scope.env(env_key) {
                let locator = format!("cursor-env:{}", sha256_hex_prefix(tok.as_bytes(), 8));
                result.accounts.push(make_cursor_account(
                    locator,
                    Some(format!("Cursor ({env_key})")),
                    tok,
                ));
                return result;
            }
        }

        let mut saw_encrypted = false;
        let mut encrypted_locator: Option<String> = None;

        // 2. auth.json under %APPDATA%/Cursor, $XDG_CONFIG_HOME/cursor, ~/.config/cursor, ~/.cursor
        for path in cursor_auth_json_candidates(scope) {
            if !path.exists() {
                continue;
            }
            if let Some(token) = read_cursor_auth_json(&path) {
                let locator = format!(
                    "cursor-auth:{}",
                    sha256_hex_prefix(path.to_string_lossy().as_bytes(), 8)
                );
                if token.starts_with(ENCRYPTED_PREFIX) {
                    saw_encrypted = true;
                    encrypted_locator.get_or_insert(locator);
                } else {
                    result
                        .accounts
                        .push(make_cursor_account(locator, None, &token));
                    return result;
                }
            }
        }

        // 3. state.vscdb SQLite ItemTable (`cursorAuth/accessToken`, legacy `cursorAuthStatus`)
        for db_path in cursor_vscdb_candidates(scope) {
            if !db_path.exists() {
                continue;
            }
            let raw = read_sqlite_item_table_value(&db_path, "cursorAuth/accessToken")
                .or_else(|| read_sqlite_item_table_value(&db_path, "cursorAuthStatus"));
            let Some(val) = raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) else {
                continue;
            };
            let locator = format!(
                "cursor-vscdb:{}",
                sha256_hex_prefix(db_path.to_string_lossy().as_bytes(), 8)
            );
            let token = extract_token_from_vscdb_value(&val);
            if val.starts_with(ENCRYPTED_PREFIX)
                || token
                    .as_deref()
                    .is_some_and(|t| t.starts_with(ENCRYPTED_PREFIX))
            {
                saw_encrypted = true;
                encrypted_locator.get_or_insert(locator);
            } else if let Some(tok) = token {
                result
                    .accounts
                    .push(make_cursor_account(locator, None, &tok));
                return result;
            }
        }

        // Preserve honest unavailable state when only an encrypted credential exists.
        if saw_encrypted {
            let locator = encrypted_locator.unwrap_or_else(|| "cursor-encrypted".to_owned());
            let mut credentials = BTreeMap::new();
            credentials.insert(
                "encrypted".to_owned(),
                UsageSecret::new("cursor-safe-storage"),
            );
            result.accounts.push(UsageAccountRef {
                account_key: locator.clone(),
                label: None,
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
            if account.secret("encrypted").is_some() {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Cursor credential is encrypted (cursor-safe-storage:v1:) and cannot be decrypted read-only."
                            .to_owned(),
                    },
                };
            }
            let Some(token) = account.secret("token") else {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Missing Cursor access token.".to_owned(),
                    },
                };
            };
            if token.starts_with(ENCRYPTED_PREFIX) {
                return UsageReport::Unavailable {
                    problem: UsageProblem::NoQuota {
                        detail: "Cursor credential is encrypted (cursor-safe-storage:v1:) and cannot be decrypted read-only."
                            .to_owned(),
                    },
                };
            }

            let secrets = account.secret_values();
            let base = ctx.base_url("cursor", DEFAULT_CURSOR_BASE_URL);
            let url = format!("{base}/aiserver.v1.DashboardService/GetCurrentPeriodUsage");
            let req = UsageHttpRequest::post_json(url, b"{}".to_vec())
                .header("Authorization", format!("Bearer {token}"))
                .header("Connect-Protocol-Version", "1")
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
                        refreshed_by: Some("cursor".to_owned()),
                    },
                };
            }
            if !(200..300).contains(&resp.status) {
                return UsageReport::Error {
                    error: format!("Cursor usage request failed (HTTP {}).", resp.status),
                    retry_at: None,
                };
            }

            let payload: Value = match resp.json() {
                Ok(v) => v,
                Err(_) => {
                    return UsageReport::Error {
                        error: "Cursor usage response was not valid JSON.".to_owned(),
                        retry_at: None,
                    };
                }
            };

            UsageReport::Available(parse_cursor_usage(&payload, ctx.now_ms))
        })
    }
}

fn make_cursor_account(locator: String, label: Option<String>, token: &str) -> UsageAccountRef {
    let mut credentials = BTreeMap::new();
    if token.starts_with(ENCRYPTED_PREFIX) {
        credentials.insert(
            "encrypted".to_owned(),
            UsageSecret::new("cursor-safe-storage"),
        );
    } else {
        credentials.insert("token".to_owned(), UsageSecret::new(token));
    }
    UsageAccountRef {
        account_key: locator.clone(),
        label,
        locator_key: locator,
        credentials,
    }
}

fn cursor_auth_json_candidates(scope: &UsageDiscoveryScope) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(appdata) = scope.app_data() {
        out.push(appdata.join("Cursor").join("auth.json"));
    }
    if let Some(cfg) = scope.config_home() {
        out.push(cfg.join("cursor").join("auth.json"));
    }
    if let Some(home) = &scope.home_dir {
        out.push(home.join(".config").join("cursor").join("auth.json"));
        out.push(home.join(".cursor").join("auth.json"));
    }
    out
}

fn cursor_vscdb_candidates(scope: &UsageDiscoveryScope) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(appdata) = scope.app_data() {
        out.push(
            appdata
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    if let Some(cfg) = scope.config_home() {
        out.push(
            cfg.join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    if let Some(home) = &scope.home_dir {
        out.push(
            home.join("Library")
                .join("Application Support")
                .join("Cursor")
                .join("User")
                .join("globalStorage")
                .join("state.vscdb"),
        );
    }
    out
}

fn read_cursor_auth_json(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let json: Value = serde_json::from_str(&raw).ok()?;
    json.get("accessToken")
        .or_else(|| json.get("access_token"))
        .or_else(|| json.get("token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn extract_token_from_vscdb_value(raw: &str) -> Option<String> {
    if raw.starts_with(ENCRYPTED_PREFIX) {
        return Some(raw.to_owned());
    }
    if let Ok(json) = serde_json::from_str::<Value>(raw) {
        return json
            .get("accessToken")
            .or_else(|| json.get("access_token"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
    }
    Some(raw.to_owned())
}

fn parse_cursor_usage(payload: &Value, now_ms: i64) -> AvailableUsageReport {
    let mut windows = Vec::new();
    let mut balances = Vec::new();

    let reset_at = payload.get("billingCycleEnd").and_then(|v| {
        v.as_i64()
            .map(format_iso_ms)
            .or_else(|| v.as_str().map(ToOwned::to_owned))
    });

    if let Some(plan) = payload.get("planUsage").and_then(Value::as_object) {
        for (field, id, label, short_label, summary) in [
            ("totalPercentUsed", "total", "Total plan", "total", true),
            ("autoPercentUsed", "auto", "Auto", "auto", false),
            ("apiPercentUsed", "api", "API", "api", true),
        ] {
            if let Some(pct) = plan.get(field).and_then(Value::as_f64) {
                let used_pct = pct.clamp(0.0, 100.0);
                windows.push(ProviderUsageWindow {
                    id: id.to_owned(),
                    label: label.to_owned(),
                    short_label: Some(short_label.to_owned()),
                    summary: Some(summary),
                    used_pct: Some(used_pct),
                    remaining_pct: Some((100.0 - used_pct).clamp(0.0, 100.0)),
                    resets_at: reset_at.clone(),
                    duration_seconds: None,
                    runs_out_at: None,
                    shortfall_pct: None,
                    tone: Some(tone_for_used_pct(used_pct)),
                });
            }
        }

        let used_usd = plan
            .get("totalSpend")
            .and_then(Value::as_f64)
            .map(|c| c / 100.0);
        let remaining_usd = plan
            .get("remaining")
            .and_then(Value::as_f64)
            .map(|c| c / 100.0);
        let limit_usd = plan.get("limit").and_then(Value::as_f64).map(|c| c / 100.0);
        if used_usd.is_some() || remaining_usd.is_some() || limit_usd.is_some() {
            balances.push(ProviderUsageBalance {
                id: "plan_spend".to_owned(),
                label: "Plan spend".to_owned(),
                short_label: Some("spend".to_owned()),
                used: used_usd,
                remaining: remaining_usd,
                limit: limit_usd,
                unit: ProviderUsageUnit::Usd,
                resets_at: reset_at,
                tone: None,
            });
        }
    }

    AvailableUsageReport {
        plan_label: payload
            .get("planLabel")
            .or_else(|| payload.get("membershipType"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        observed_at: Some(format_iso_ms(now_ms)),
        windows,
        balances: (!balances.is_empty()).then_some(balances),
        details: None,
    }
}
