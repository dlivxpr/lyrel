//! Typed DTOs and pure JSON parsers for **Provider** catalog, instances, CLI installation, preferences, and switching.

use nsh_core::prelude::*;
use serde_json::Value;

use crate::dto::{opt_str, payload_of, req_str_lossy as req_str, str_vec};

/// Registered **Provider** (or **Provider instance**) summary returned by `list_available_providers_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct AvailableProviderDto {
    /// Provider or instance identifier.
    pub provider: String,
    /// Human-readable display label.
    pub label: Option<String>,
    /// Short provider description.
    pub description: Option<String>,
    /// Setup/troubleshooting documentation URL.
    pub docs_url: Option<String>,
    /// Default mode ID for new sessions, when applicable.
    pub default_mode_id: Option<String>,
    /// Whether the provider reports itself as available right now.
    pub available: bool,
    /// Parent provider ID when derived (`extends`) or `"acp"` for custom command providers.
    pub extends: Option<String>,
    /// Optional human-readable display name.
    pub display_name: Option<String>,
    /// Snapshot refresh policy (`"background"` or `"on_demand"`).
    pub catalog_refresh: Option<String>,
    /// Whether the provider supports native Lyrel tool injection.
    pub supports_native_paseo_tools: bool,
    /// Whether the provider exposes CLI `inspect` / `checkForUpdates` / `update` hooks.
    pub has_installation_hooks: bool,
    /// Whether explicit configuration is required before starting sessions.
    pub requires_configuration: bool,
    /// Whether this built-in provider is disabled by default and requires explicit opt-in.
    pub requires_opt_in: bool,
    /// Whether this provider is currently enabled in configuration.
    pub enabled: bool,
    /// Whether the provider's binary/runtime is installed on the host, independent of opt-in.
    pub installed: bool,
    /// Provider readiness status (`"ready" | "loading" | "error" | "unavailable"`).
    pub status: Option<String>,
    /// Diagnostic summary when unavailable or errored.
    pub diagnostic: Option<String>,
}

/// Input DTO for switching an existing agent session to another provider (`agent.provider.switch.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SwitchAgentProviderInputDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Target provider identifier.
    pub provider: String,
    /// Optional target model identifier.
    pub model: Option<String>,
    /// Optional target mode identifier.
    pub mode_id: Option<String>,
    /// Optional target thinking option identifier.
    pub thinking_option_id: Option<String>,
    /// Optional JSON-serialized provider options object.
    pub provider_options_json: Option<String>,
    /// Active turn handling (`"reject" | "interrupt"`).
    pub active_turn_behavior: Option<String>,
    /// Whether pending permissions may be auto-denied when interrupting.
    pub clear_pending_permissions: Option<bool>,
}

/// Input DTO for applying bundled agent configuration (`agent.config.apply.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ApplyAgentConfigInputDto {
    /// Target agent session identifier.
    pub agent_id: String,
    /// Optional model identifier (`""` or omitted leaves unchanged; pass `clear_model: true` to clear).
    pub model_id: Option<String>,
    /// When `true`, explicitly sends `"modelId": null`.
    pub clear_model: Option<bool>,
    /// Optional mode identifier.
    pub mode_id: Option<String>,
    /// Optional thinking option identifier.
    pub thinking_option_id: Option<String>,
    /// When `true`, explicitly sends `"thinkingOptionId": null`.
    pub clear_thinking: Option<bool>,
    /// Optional JSON-serialized provider options object.
    pub options_json: Option<String>,
    /// Optional expected current provider ID guard.
    pub expected_provider: Option<String>,
}

/// Diagnostic response DTO returned by `provider_diagnostic_request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderDiagnosticDto {
    /// Provider identifier.
    pub provider: String,
    /// Diagnostic text for troubleshooting.
    pub diagnostic: String,
}

/// Persisted provider ordering & per-provider preferences (`lyrel.provider.preferences_*`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderPreferencesDto {
    /// Explicit provider display order.
    pub order: Vec<String>,
    /// JSON-serialized map of provider ID -> preference entry.
    pub overrides_json: String,
}

/// Input DTO for updating provider preferences (`lyrel.provider.preferences_set.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct SetProviderPreferencesInputDto {
    /// When set, updates only this provider's preference entry.
    pub provider: Option<String>,
    /// Enablement override for `provider`.
    pub enabled: Option<bool>,
    /// JSON-serialized string-to-string custom env map for `provider`.
    pub custom_env_json: Option<String>,
    /// Custom CLI arguments for `provider`.
    pub custom_args: Option<Vec<String>>,
    /// Default model ID for `provider`.
    pub default_model: Option<String>,
    /// Default mode ID for `provider`.
    pub default_mode: Option<String>,
    /// Default thinking option ID for `provider`.
    pub default_thinking: Option<String>,
    /// JSON-serialized default provider options object for `provider`.
    pub provider_options_json: Option<String>,
    /// Explicit full order list (when updating whole `ProviderPreferences`).
    pub order: Option<Vec<String>>,
    /// JSON-serialized full overrides map (when updating whole `ProviderPreferences`).
    pub overrides_json: Option<String>,
}

/// Persisted **Provider instance** record returned by `lyrel.provider_instance.*`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderInstanceDto {
    /// Unique instance identifier.
    pub instance_id: String,
    /// Parent provider identifier that this instance extends.
    pub extends: String,
    /// Display name shown in **Agent controls** and Settings.
    pub display_name: String,
    /// JSON-serialized provider configuration overrides.
    pub config_json: String,
    /// Optional credentials directory path.
    pub credentials_dir: Option<String>,
    /// `true` when Lyrel created and owns `credentials_dir`.
    pub owns_directory: bool,
    /// `true` when deletion is in progress.
    pub deletion_pending: bool,
    /// Creation timestamp (ISO-8601).
    pub created_at: String,
    /// Last update timestamp (ISO-8601).
    pub updated_at: String,
}

/// Input DTO for creating a **Provider instance** (`lyrel.provider_instance.create.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CreateProviderInstanceInputDto {
    /// Lowercase identifier (`[a-z0-9][a-z0-9_-]{0,63}`).
    pub instance_id: String,
    /// Parent provider identifier (cannot extend another instance).
    pub extends: String,
    /// Human-readable display name.
    pub display_name: String,
    /// Optional JSON object string of configuration overrides.
    pub config_json: Option<String>,
    /// Optional explicit external credentials directory (never deleted by Lyrel).
    pub credentials_dir: Option<String>,
    /// When `true` and `credentials_dir` is omitted, creates an isolated private credentials dir.
    pub isolate_credentials: Option<bool>,
}

/// Patch DTO for updating a **Provider instance** (`lyrel.provider_instance.update.request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct UpdateProviderInstanceInputDto {
    /// Optional updated display name.
    pub display_name: Option<String>,
    /// Optional JSON object string replacing configuration overrides.
    pub config_json: Option<String>,
    /// Optional updated external credentials directory path.
    pub credentials_dir: Option<String>,
    /// When `true`, clears `credentials_dir` back to inherited credentials.
    pub clear_credentials_dir: Option<bool>,
    /// When `true` and no credentials dir is set, allocates an isolated private directory.
    pub isolate_credentials: Option<bool>,
}

/// CLI installation inspection result returned by `provider.installation.inspect.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderInstallationInfoDto {
    /// Provider identifier.
    pub provider: String,
    /// `true` if the CLI binary was found and responded cleanly.
    pub installed: bool,
    /// Resolved executable path, when found.
    pub binary_path: Option<String>,
    /// Reported version string, when detected.
    pub version: Option<String>,
    /// Install method hint (e.g. `"npm"`, `"brew"`, `"binary"`), when known.
    pub install_method: Option<String>,
    /// Latest known version, when reported.
    pub latest_version: Option<String>,
}

/// CLI update check result returned by `provider.installation.check_updates.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderUpdateCheckResultDto {
    /// Provider identifier.
    pub provider: String,
    /// Current installed version, when known.
    pub current_version: Option<String>,
    /// Latest available version, when detected.
    pub latest_version: Option<String>,
    /// `true` when an update is available.
    pub update_available: bool,
}

/// CLI update execution outcome returned by `provider.installation.update.request`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProviderUpdateOutcomeDto {
    /// Provider identifier.
    pub provider: String,
    /// `true` if update exited with status 0 and was not cancelled.
    pub success: bool,
    /// Process exit code, when available.
    pub exit_code: Option<i32>,
    /// Captured stdout/stderr output (bounded to `64 KiB`).
    pub output: String,
    /// `true` if output exceeded `64 KiB` and was truncated.
    pub truncated: bool,
    /// `true` if cancelled due to daemon shutdown.
    pub cancelled: bool,
    /// Total elapsed duration in milliseconds.
    pub duration_ms: u64,
    /// Error summary when `!success`.
    pub error: Option<String>,
}

pub fn parse_available_providers(resp: &Value) -> Vec<AvailableProviderDto> {
    let p = payload_of(resp);
    p.get("providers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| {
                    let available = item
                        .get("available")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let enabled = item.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                    let installed = item
                        .get("installed")
                        .and_then(Value::as_bool)
                        .unwrap_or(available);
                    AvailableProviderDto {
                        provider: req_str(item, "provider"),
                        label: opt_str(item, "label"),
                        description: opt_str(item, "description"),
                        docs_url: opt_str(item, "docsUrl"),
                        default_mode_id: opt_str(item, "defaultModeId"),
                        available,
                        extends: opt_str(item, "extends"),
                        display_name: opt_str(item, "displayName"),
                        catalog_refresh: opt_str(item, "catalogRefresh"),
                        supports_native_paseo_tools: item
                            .get("supportsNativePaseoTools")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        has_installation_hooks: item
                            .get("hasInstallationHooks")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        requires_configuration: item
                            .get("requiresConfiguration")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        requires_opt_in: item
                            .get("requiresOptIn")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                        enabled,
                        installed,
                        status: opt_str(item, "status"),
                        diagnostic: opt_str(item, "diagnostic"),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_provider_diagnostic(resp: &Value) -> ProviderDiagnosticDto {
    let p = payload_of(resp);
    ProviderDiagnosticDto {
        provider: req_str(p, "provider"),
        diagnostic: req_str(p, "diagnostic"),
    }
}

pub fn parse_provider_preferences(resp: &Value) -> ProviderPreferencesDto {
    let p = payload_of(resp);
    let prefs = p.get("preferences").unwrap_or(p);
    let order = str_vec(prefs, "order");
    let overrides_json = prefs
        .get("overrides")
        .filter(|v| v.is_object())
        .and_then(|v| serde_json::to_string(v).ok())
        .unwrap_or_else(|| "{}".to_owned());
    ProviderPreferencesDto {
        order,
        overrides_json,
    }
}

pub fn parse_provider_instance_value(v: &Value) -> ProviderInstanceDto {
    let config_json = v
        .get("config")
        .filter(|c| !c.is_null())
        .and_then(|c| serde_json::to_string(c).ok())
        .unwrap_or_else(|| "{}".to_owned());
    ProviderInstanceDto {
        instance_id: req_str(v, "instanceId"),
        extends: req_str(v, "extends"),
        display_name: req_str(v, "displayName"),
        config_json,
        credentials_dir: opt_str(v, "credentialsDir"),
        owns_directory: v
            .get("ownsDirectory")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        deletion_pending: v
            .get("deletionPending")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        created_at: req_str(v, "createdAt"),
        updated_at: req_str(v, "updatedAt"),
    }
}

pub fn parse_provider_instances(resp: &Value) -> Vec<ProviderInstanceDto> {
    let p = payload_of(resp);
    p.get("instances")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_provider_instance_value).collect())
        .unwrap_or_default()
}

pub fn parse_provider_instance_single(resp: &Value) -> ProviderInstanceDto {
    let p = payload_of(resp);
    let inst = p.get("instance").unwrap_or(p);
    parse_provider_instance_value(inst)
}

pub fn parse_installation_info(resp: &Value) -> ProviderInstallationInfoDto {
    let p = payload_of(resp);
    let info = p.get("installation").unwrap_or(p);
    ProviderInstallationInfoDto {
        provider: req_str(info, "provider"),
        installed: info
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        binary_path: opt_str(info, "binaryPath"),
        version: opt_str(info, "version"),
        install_method: opt_str(info, "installMethod"),
        latest_version: opt_str(info, "latestVersion"),
    }
}

pub fn parse_update_check_result(resp: &Value) -> ProviderUpdateCheckResultDto {
    let p = payload_of(resp);
    let res = p.get("result").unwrap_or(p);
    ProviderUpdateCheckResultDto {
        provider: req_str(res, "provider"),
        current_version: opt_str(res, "currentVersion"),
        latest_version: opt_str(res, "latestVersion"),
        update_available: res
            .get("updateAvailable")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

pub fn parse_update_outcome(resp: &Value) -> ProviderUpdateOutcomeDto {
    let p = payload_of(resp);
    let out = p.get("outcome").unwrap_or(p);
    ProviderUpdateOutcomeDto {
        provider: req_str(out, "provider"),
        success: out.get("success").and_then(Value::as_bool).unwrap_or(false),
        exit_code: out
            .get("exitCode")
            .and_then(Value::as_i64)
            .map(|c| c as i32),
        output: req_str(out, "output"),
        truncated: out
            .get("truncated")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        cancelled: out
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        duration_ms: out.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
        error: opt_str(out, "error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_provider_instance_and_cli_lifecycle_dtos() {
        let inst_resp = json!({
            "payload": {
                "instances": [{
                    "instanceId": "claude-work",
                    "extends": "claude",
                    "displayName": "Claude Work",
                    "config": { "model": "sonnet" },
                    "credentialsDir": "/tmp/creds",
                    "ownsDirectory": true,
                    "deletionPending": false,
                    "createdAt": "2026-12-27T00:00:00Z",
                    "updatedAt": "2026-12-27T00:00:00Z"
                }]
            }
        });
        let list = parse_provider_instances(&inst_resp);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].instance_id, "claude-work");
        assert!(list[0].owns_directory);

        let upd = json!({
            "payload": {
                "outcome": {
                    "provider": "claude",
                    "success": true,
                    "exitCode": 0,
                    "output": "updated",
                    "truncated": false,
                    "cancelled": false,
                    "durationMs": 420
                }
            }
        });
        let parsed = parse_update_outcome(&upd);
        assert!(parsed.success);
        assert_eq!(parsed.duration_ms, 420);
    }

    #[test]
    fn parses_enriched_available_providers_preferences_and_diagnostics() {
        let avail_resp = json!({
            "payload": {
                "providers": [{
                    "provider": "claude",
                    "name": "Claude Code",
                    "label": "Claude Code",
                    "description": "Anthropic coding agent",
                    "docsUrl": "https://docs.anthropic.com",
                    "defaultModeId": "default",
                    "enabled": true,
                    "requiresOptIn": false,
                    "requiresConfiguration": false,
                    "available": true,
                    "installed": true,
                    "hasInstallationHooks": true,
                    "status": "ready",
                    "modes": [{
                        "id": "bypassPermissions",
                        "label": "Bypass Permissions",
                        "icon": "danger",
                        "colorTier": "danger",
                        "permissionTier": "unattended",
                        "isUnattended": true
                    }]
                }]
            }
        });
        let providers = parse_available_providers(&avail_resp);
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0].provider, "claude");
        assert_eq!(providers[0].label.as_deref(), Some("Claude Code"));
        assert_eq!(providers[0].default_mode_id.as_deref(), Some("default"));
        assert_eq!(providers[0].status.as_deref(), Some("ready"));
        assert!(providers[0].enabled);
        assert!(providers[0].installed);
        assert!(providers[0].has_installation_hooks);

        let prefs_resp = json!({
            "payload": {
                "preferences": {
                    "order": ["omp", "pi", "kimi"],
                    "overrides": {
                        "kimi": {
                            "enabled": true,
                            "defaultModel": "kimi-k2"
                        }
                    }
                }
            }
        });
        let prefs = parse_provider_preferences(&prefs_resp);
        assert_eq!(prefs.order, vec!["omp", "pi", "kimi"]);
        assert!(prefs.overrides_json.contains("kimi-k2"));

        let diag_resp = json!({
            "payload": {
                "provider": "omp",
                "diagnostic": "omp binary OK"
            }
        });
        let diag = parse_provider_diagnostic(&diag_resp);
        assert_eq!(diag.provider, "omp");
        assert_eq!(diag.diagnostic, "omp binary OK");
    }
}
