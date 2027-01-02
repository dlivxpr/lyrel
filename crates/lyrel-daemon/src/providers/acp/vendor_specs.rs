//! ACP provider specifications, permission evaluation, config options, and slash commands.

use super::ndjson_transport::{DEFAULT_ACP_MAX_LINE_BYTES, DEFAULT_ACP_REQUEST_TIMEOUT};

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents::{
    AgentCapabilityFlags, AgentSlashCommand, CatalogRefreshPolicy, LaunchWrap, PermissionOption,
    PermissionOptionKind, ToolPolicy, ToolPolicyDecision,
};
use crate::managed_processes::ManagedProcessLedger;

/// Outcome of evaluating [`ToolPolicy`] against ordered ACP permission options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpPermissionDecision {
    /// Exactly one `allow`-kind option exists and policy allows automatic approval.
    AutoAllow { option_id: String },
    /// Policy denies the tool call.
    AutoReject {
        option_id: Option<String>,
        message: String,
    },
    /// Must surface the permission card verbatim to the user (including when multiple `allow`
    /// options exist, even under `ToolPolicy { unmatched: Allow }`).
    PromptUser,
}

/// Parses ACP permission options while strictly preserving wire order verbatim.
pub fn parse_permission_options(raw_options: &[Value]) -> Vec<PermissionOption> {
    let mut out = Vec::with_capacity(raw_options.len());
    for opt in raw_options {
        let Some(option_id) = opt
            .get("optionId")
            .or_else(|| opt.get("option_id"))
            .or_else(|| opt.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let label = opt
            .get("name")
            .or_else(|| opt.get("label"))
            .and_then(Value::as_str)
            .unwrap_or(option_id)
            .to_owned();
        let kind_raw = opt.get("kind").and_then(Value::as_str).unwrap_or("");
        let kind = match kind_raw {
            "allow_once" | "allowOnce" => PermissionOptionKind::AllowOnce,
            "allow_always" | "allowAlways" => PermissionOptionKind::AllowAlways,
            "reject_once" | "rejectOnce" => PermissionOptionKind::RejectOnce,
            "reject_always" | "rejectAlways" => PermissionOptionKind::RejectAlways,
            _ => PermissionOptionKind::RejectOnce,
        };
        let description = opt
            .get("description")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        out.push(PermissionOption {
            option_id: option_id.to_owned(),
            label,
            kind,
            description,
        });
    }
    out
}

/// Returns the unique `allow`-kind option **if and only if** `options` contains strictly one
/// `allow` option. Returns `None` when zero or multiple `allow` options are present so callers
/// never auto-approve ambiguous choices.
pub fn select_unique_allow_option(options: &[PermissionOption]) -> Option<&PermissionOption> {
    let mut iter = options.iter().filter(|o| o.kind.is_allow());
    let first = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    Some(first)
}

/// Evaluates whether an ACP permission request can be auto-handled or must prompt the user.
pub fn evaluate_acp_permission(
    policy: &ToolPolicy,
    tool_name: &str,
    options: &[PermissionOption],
) -> AcpPermissionDecision {
    match policy.evaluate(tool_name) {
        Ok(ToolPolicyDecision::Allow) => match select_unique_allow_option(options) {
            Some(opt) => AcpPermissionDecision::AutoAllow {
                option_id: opt.option_id.clone(),
            },
            // Zero OR multiple allow options MUST NEVER auto-allow!
            None => AcpPermissionDecision::PromptUser,
        },
        Ok(ToolPolicyDecision::Deny { message }) => {
            let reject_id = options
                .iter()
                .find(|o| !o.kind.is_allow())
                .map(|o| o.option_id.clone());
            AcpPermissionDecision::AutoReject {
                option_id: reject_id,
                message,
            }
        }
        Ok(ToolPolicyDecision::Ask) => AcpPermissionDecision::PromptUser,
        Err(err) => {
            let reject_id = options
                .iter()
                .find(|o| !o.kind.is_allow())
                .map(|o| o.option_id.clone());
            AcpPermissionDecision::AutoReject {
                option_id: reject_id,
                message: err.to_string(),
            }
        }
    }
}

// ── ACP Dynamic Config Options ───────────────────────────────────────────────

/// One selectable value inside an ACP dynamic configuration option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigSelectOption {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Dynamic ACP configuration option advertised by `session/new`, `session/load`,
/// `session/resume`, or `config_option_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_value: Option<String>,
    #[serde(default)]
    pub options: Vec<AcpConfigSelectOption>,
}

impl AcpConfigOption {
    fn from_value(v: &Value) -> Option<Self> {
        let id = v.get("id").and_then(Value::as_str)?.to_owned();
        let name = v
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let category = v
            .get("category")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let current_value = v
            .get("currentValue")
            .or_else(|| v.get("current_value"))
            .and_then(|val| match val {
                Value::String(s) => Some(s.clone()),
                Value::Bool(b) => Some(b.to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            });
        let mut options = Vec::new();
        if let Some(arr) = v.get("options").and_then(Value::as_array) {
            for item in arr {
                if let Some(nested) = item.get("options").and_then(Value::as_array) {
                    // Support ACP grouped select options.
                    for sub in nested {
                        if let Some(opt) = parse_select_option(sub) {
                            options.push(opt);
                        }
                    }
                } else if let Some(opt) = parse_select_option(item) {
                    options.push(opt);
                }
            }
        }
        Some(Self {
            id,
            name,
            category,
            current_value,
            options,
        })
    }

    pub(super) fn is_mode(&self) -> bool {
        self.category.as_deref() == Some("mode") || self.id == "mode"
    }

    pub(super) fn is_model(&self) -> bool {
        self.category.as_deref() == Some("model") || self.id == "model"
    }

    pub(super) fn is_thought_level(&self) -> bool {
        self.category.as_deref() == Some("thought_level") || self.id == "thought_level"
    }
}

pub(super) fn parse_select_option(item: &Value) -> Option<AcpConfigSelectOption> {
    let value = item.get("value").and_then(|val| match val {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })?;
    let name = item
        .get("name")
        .or_else(|| item.get("label"))
        .and_then(Value::as_str)
        .unwrap_or(&value)
        .to_owned();
    let description = item
        .get("description")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(AcpConfigSelectOption {
        value,
        name,
        description,
    })
}

pub(super) fn parse_config_options(value: &Value) -> Vec<AcpConfigOption> {
    value
        .as_array()
        .map(|arr| arr.iter().filter_map(AcpConfigOption::from_value).collect())
        .unwrap_or_default()
}

pub(super) fn parse_slash_commands(value: &Value) -> Vec<AgentSlashCommand> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|cmd| {
            let name = cmd.get("name").and_then(Value::as_str)?.to_owned();
            let description = cmd
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let argument_hint = cmd
                .get("input")
                .and_then(|i| i.get("hint"))
                .or_else(|| cmd.get("argumentHint"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let kind = cmd
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("provider")
                .to_owned();
            Some(AgentSlashCommand {
                name,
                description,
                argument_hint,
                kind,
            })
        })
        .collect()
}

// ── ACP Client Terminal Manager ──────────────────────────────────────────────

pub(super) type TerminalExitStatus = Option<(Option<i32>, Option<String>)>;

/// Model discovery strategy used by [`AcpProvider::fetch_catalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AcpModelDiscoveryMode {
    /// Standard ACP discovery: `initialize` + `session/new`.
    #[default]
    Standard,
    /// Cursor specialization: calls `cursor/list_available_models` directly after `initialize`
    /// without creating a probe session (avoids polluting CLI preference and history).
    CursorListAvailableModels,
    /// Kimi specialization: calls `session/new`, then selects each model and probes its
    /// `thought_level` dynamic config option individually.
    KimiProbeThoughtLevels,
}

/// Declarative specification driving one ACP-compatible provider via [`AcpProvider`].
#[derive(Debug, Clone)]
pub struct AcpProviderSpec {
    pub provider_id: String,
    pub display_name: String,
    pub description: String,
    pub docs_url: Option<String>,
    pub default_mode_id: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Optional env var carrying an isolated credentials directory when provided.
    pub credentials_dir_env: Option<String>,
    /// Optional parent provider ID returned by [`ProviderClient::parent_provider_id`].
    pub parent_provider_id: Option<String>,
    /// Opt-in flag: true when provider must be explicitly configured before becoming available.
    pub requires_configuration: bool,
    /// Set to `true` once the user has explicitly supplied configuration for an opt-in provider.
    pub configured: bool,
    /// True for providers (such as Hoplite) whose catalog is scoped strictly to a workspace `cwd`.
    pub workspace_only_catalog: bool,
    /// True for providers (such as Copilot) requiring an explicit initial model selection RPC.
    pub select_initial_model_explicitly: bool,
    /// Optional wait for the initial slash-command notification during catalog discovery (e.g. Trae `10s`).
    pub initial_commands_wait: Option<Duration>,
    /// Optional extra `clientCapabilities._meta` merged during `initialize` (e.g. Cursor).
    pub client_capability_meta: Option<Value>,
    /// Optional vendor notification name delivering slash commands (e.g. Kiro `_kiro.dev/commands/available`).
    pub extra_commands_notification: Option<String>,
    /// Optional mode ID enabling auto-allow behavior (e.g. Copilot `allow-all`).
    pub auto_allow_mode_id: Option<String>,
    /// Synthetic `"full-access"` mode ID backed by this native ACP mode ID + auto-approve
    /// (e.g. Antigravity `default`, Hermes `ask`).
    pub synthetic_full_access_native_mode: Option<String>,
    /// True when changing models changes available `thought_level` options (Antigravity).
    pub per_model_thinking_options: bool,
    /// Minimum CLI semver required before use (e.g. Antigravity `1.5.1`).
    pub min_version: Option<(u64, u64, u64)>,
    /// Emit SSH sign-in troubleshooting hints when running over SSH (Antigravity).
    pub ssh_auth_hint: bool,
    /// Ignore relayed subagent tool calls matching `<uuid>:<subcall>` (Antigravity).
    pub ignore_relayed_subagent_tool_calls: bool,
    /// Inject `antigravity.systemPrompt.append` metadata on `session/new` & `session/load` when supported.
    pub inject_antigravity_system_prompt_meta: bool,
    /// Defer `session/prompt` turn completion while non-daemon / non-recurring tools remain running.
    pub defer_turn_on_running_tools: bool,
    /// Forward mid-turn `steer_active_turn` as `session/prompt` when the ACP agent steers queued prompts.
    pub steer_pending_prompt: bool,
    /// Split legacy `<model>-<effort>` identifiers into `(model, effort)` on `set_model`.
    pub split_legacy_model_effort: bool,
    /// True when the provider supports the `fast` dynamic option (e.g. Cursor).
    pub supports_fast_option: bool,
    /// Discovery flow used in `fetch_catalog`.
    pub model_discovery_mode: AcpModelDiscoveryMode,
    /// Refresh scheduling policy (defaults to [`CatalogRefreshPolicy::OnDemand`]).
    pub catalog_refresh: CatalogRefreshPolicy,
    /// Base capabilities advertised before live handshake overrides.
    pub default_capabilities: AgentCapabilityFlags,
    /// Bounded ndjson line limit (`DEFAULT_ACP_MAX_LINE_BYTES`).
    pub max_line_bytes: usize,
    /// Default request timeout (`DEFAULT_ACP_REQUEST_TIMEOUT`).
    pub request_timeout: Duration,
    /// True when constructed from a user-supplied custom command (`extends: "acp"`).
    pub is_custom_command: bool,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
}

impl AcpProviderSpec {
    /// Creates a standard ACP specification with safe defaults (`OnDemand` refresh, `shell: false`).
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            description: String::new(),
            docs_url: None,
            default_mode_id: None,
            command: command.into(),
            args,
            env: BTreeMap::new(),
            credentials_dir_env: None,
            parent_provider_id: None,
            requires_configuration: false,
            configured: true,
            workspace_only_catalog: false,
            select_initial_model_explicitly: false,
            initial_commands_wait: None,
            client_capability_meta: None,
            extra_commands_notification: None,
            auto_allow_mode_id: None,
            synthetic_full_access_native_mode: None,
            per_model_thinking_options: false,
            min_version: None,
            ssh_auth_hint: false,
            ignore_relayed_subagent_tool_calls: false,
            inject_antigravity_system_prompt_meta: false,
            defer_turn_on_running_tools: false,
            steer_pending_prompt: false,
            split_legacy_model_effort: false,
            supports_fast_option: false,
            model_discovery_mode: AcpModelDiscoveryMode::Standard,
            catalog_refresh: CatalogRefreshPolicy::OnDemand,
            default_capabilities: AgentCapabilityFlags {
                supports_streaming: true,
                supports_session_persistence: true,
                supports_session_listing: false,
                supports_dynamic_modes: true,
                supports_mcp_servers: true,
                supports_reasoning_stream: true,
                supports_tool_invocations: true,
                supports_rewind_conversation: false,
                supports_rewind_files: false,
                supports_rewind_both: false,
                supports_steer: false,
                per_task_stop_affordance: false,
                supports_launch_wrap: true,
            },
            max_line_bytes: DEFAULT_ACP_MAX_LINE_BYTES,
            request_timeout: DEFAULT_ACP_REQUEST_TIMEOUT,
            is_custom_command: false,
            launch_wrap: None,
        }
    }
}

/// Optional runtime configuration passed when constructing [`AcpProvider`].
#[derive(Clone, Default)]
pub struct AcpClientConfig {
    pub ledger: Option<Arc<ManagedProcessLedger>>,
}

// ── Shared AcpProvider implementation ────────────────────────────────────────
