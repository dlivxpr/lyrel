//! Built-in ACP **Provider** definitions (core, vendor-specialized, pure-Rust former plugins per
//! ADR-0004) and **Custom command provider** (`extends: "acp"`) construction.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;

use crate::agent_types::LaunchWrap;
use crate::managed_processes::ManagedProcessLedger;
use crate::providers::acp_client::{AcpModelDiscoveryMode, AcpProvider, AcpProviderSpec};

// ── Provider IDs ─────────────────────────────────────────────────────────────

pub const COPILOT_PROVIDER_ID: &str = "copilot";
pub const CURSOR_PROVIDER_ID: &str = "cursor";
pub const KIMI_PROVIDER_ID: &str = "kimi";
pub const KIRO_PROVIDER_ID: &str = "kiro";
pub const TRAE_PROVIDER_ID: &str = "trae";

pub const ANTIGRAVITY_PROVIDER_ID: &str = "antigravity";
pub const MISTRAL_VIBE_PROVIDER_ID: &str = "mistral-vibe";
pub const FX_PROVIDER_ID: &str = "fx";
pub const GOOSE_PROVIDER_ID: &str = "goose";
pub const HERMES_PROVIDER_ID: &str = "hermes";
pub const HOPLITE_PROVIDER_ID: &str = "hoplite";

/// Default wait for Trae's initial slash-command notification during catalog discovery (`10s`).
pub const DEFAULT_TRAE_INITIAL_COMMANDS_WAIT: Duration = Duration::from_secs(10);

/// Built-in ACP provider identifiers reserved against custom provider collisions.
const BUILTIN_ACP_IDS: &[&str] = &[
    COPILOT_PROVIDER_ID,
    CURSOR_PROVIDER_ID,
    KIMI_PROVIDER_ID,
    KIRO_PROVIDER_ID,
    TRAE_PROVIDER_ID,
    ANTIGRAVITY_PROVIDER_ID,
    MISTRAL_VIBE_PROVIDER_ID,
    FX_PROVIDER_ID,
    GOOSE_PROVIDER_ID,
    HERMES_PROVIDER_ID,
    HOPLITE_PROVIDER_ID,
];

// ── Core & vendor-specialized ACP providers ──────────────────────────────────

/// GitHub Copilot (`copilot --acp`, full URI mode IDs, `selectInitialModelExplicitly: true`,
/// `allow-all` mode).
pub fn copilot_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        COPILOT_PROVIDER_ID,
        "GitHub Copilot",
        command_override.unwrap_or("copilot"),
        vec!["--acp".to_owned()],
    );
    spec.description = "GitHub Copilot coding agent via ACP".to_owned();
    spec.docs_url = Some("https://docs.github.com/en/copilot".to_owned());
    spec.select_initial_model_explicitly = true;
    spec.auto_allow_mode_id = Some("allow-all".to_owned());
    spec
}

/// Cursor (`cursor-agent acp`, `cursor/list_available_models` avoiding CLI preference/history
/// pollution, `fast` option, `parameterizedModelPicker`).
pub fn cursor_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        CURSOR_PROVIDER_ID,
        "Cursor",
        command_override.unwrap_or("cursor-agent"),
        vec!["acp".to_owned()],
    );
    spec.description = "Cursor coding agent via ACP".to_owned();
    spec.docs_url = Some("https://cursor.com/docs".to_owned());
    spec.model_discovery_mode = AcpModelDiscoveryMode::CursorListAvailableModels;
    spec.supports_fast_option = true;
    spec.client_capability_meta = Some(json!({ "parameterizedModelPicker": true }));
    spec.initial_commands_wait = Some(Duration::from_millis(250));
    spec
}

/// Kimi (`kimi acp`, per-model `thought_level` probe).
pub fn kimi_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        KIMI_PROVIDER_ID,
        "Kimi",
        command_override.unwrap_or("kimi"),
        vec!["acp".to_owned()],
    );
    spec.description = "Kimi CLI coding agent via ACP".to_owned();
    spec.docs_url = Some("https://kimi.moonshot.cn/".to_owned());
    spec.model_discovery_mode = AcpModelDiscoveryMode::KimiProbeThoughtLevels;
    spec
}

/// Kiro (`kiro-cli acp`, listens for `_kiro.dev/commands/available`).
pub fn kiro_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        KIRO_PROVIDER_ID,
        "Kiro",
        command_override.unwrap_or("kiro-cli"),
        vec!["acp".to_owned()],
    );
    spec.description = "AWS Kiro CLI coding agent via ACP".to_owned();
    spec.docs_url = Some("https://kiro.dev/".to_owned());
    spec.extra_commands_notification = Some("_kiro.dev/commands/available".to_owned());
    spec.initial_commands_wait = Some(DEFAULT_TRAE_INITIAL_COMMANDS_WAIT);
    spec
}

/// Trae (`trae-cli acp`, waits up to `initial_commands_wait` — default `10s` — for initial
/// slash commands during catalog discovery).
pub fn trae_spec(
    command_override: Option<&str>,
    initial_commands_wait: Option<Duration>,
) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        TRAE_PROVIDER_ID,
        "Trae",
        command_override.unwrap_or("trae-cli"),
        vec!["acp".to_owned()],
    );
    spec.description = "Trae CLI coding agent via ACP".to_owned();
    spec.docs_url = Some("https://www.trae.ai/".to_owned());
    spec.default_capabilities.supports_session_persistence = false;
    spec.initial_commands_wait =
        Some(initial_commands_wait.unwrap_or(DEFAULT_TRAE_INITIAL_COMMANDS_WAIT));
    spec
}

// ── Pure-Rust built-in former plugin ACP providers (ADR-0004) ────────────────

/// Antigravity (built-in pure-Rust port of former Paseo plugin).
pub fn antigravity_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        ANTIGRAVITY_PROVIDER_ID,
        "Antigravity",
        command_override.unwrap_or("agy"),
        vec!["acp".to_owned()],
    );
    spec.description = "Google Antigravity coding agent via ACP".to_owned();
    spec.docs_url = Some("https://antigravity.google/".to_owned());
    spec.default_mode_id = Some("full-access".to_owned());
    spec.min_version = Some((1, 5, 1));
    spec.per_model_thinking_options = true;
    spec.initial_commands_wait = Some(Duration::from_millis(250));
    spec.synthetic_full_access_native_mode = Some("default".to_owned());
    spec.ssh_auth_hint = true;
    spec.ignore_relayed_subagent_tool_calls = true;
    spec.inject_antigravity_system_prompt_meta = true;
    spec.defer_turn_on_running_tools = true;
    spec.steer_pending_prompt = true;
    spec.split_legacy_model_effort = true;
    spec
}

/// Mistral Vibe (built-in pure-Rust port of former Paseo plugin).
pub fn mistral_vibe_spec(command_override: Option<&str>) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        MISTRAL_VIBE_PROVIDER_ID,
        "Mistral Vibe",
        command_override.unwrap_or("vibe-acp"),
        Vec::new(),
    );
    spec.description = "Mistral Vibe coding agent via ACP".to_owned();
    spec.docs_url = Some("https://docs.mistral.ai/".to_owned());
    spec.initial_commands_wait = Some(Duration::from_millis(250));
    spec
}

/// fx (opt-in built-in pure-Rust port of former Paseo plugin; `requiresConfiguration: true`).
pub fn fx_spec(command_override: Option<&str>, configured: bool) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        FX_PROVIDER_ID,
        "fx",
        command_override.unwrap_or("fx"),
        vec!["acp".to_owned()],
    );
    spec.description = "fx coding agent via ACP".to_owned();
    spec.requires_configuration = true;
    spec.configured = configured;
    spec
}

/// Goose (opt-in built-in pure-Rust port of former Paseo plugin; `requiresConfiguration: true`).
pub fn goose_spec(command_override: Option<&str>, configured: bool) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        GOOSE_PROVIDER_ID,
        "Goose",
        command_override.unwrap_or("goose"),
        vec!["acp".to_owned()],
    );
    spec.description = "Block Goose coding agent via ACP".to_owned();
    spec.docs_url = Some("https://block.github.io/goose/".to_owned());
    spec.requires_configuration = true;
    spec.configured = configured;
    spec
}

/// Hermes (opt-in built-in pure-Rust port of former Paseo plugin; `requiresConfiguration: true`).
pub fn hermes_spec(command_override: Option<&str>, configured: bool) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        HERMES_PROVIDER_ID,
        "Hermes",
        command_override.unwrap_or("hermes"),
        vec!["acp".to_owned()],
    );
    spec.description = "Nous Research Hermes agent via ACP".to_owned();
    spec.requires_configuration = true;
    spec.configured = configured;
    spec.synthetic_full_access_native_mode = Some("ask".to_owned());
    spec
}

/// Hoplite (opt-in built-in pure-Rust port of former Paseo plugin;
/// `requiresConfiguration: true`, `workspaceOnlyCatalog: true`).
pub fn hoplite_spec(command_override: Option<&str>, configured: bool) -> AcpProviderSpec {
    let mut spec = AcpProviderSpec::new(
        HOPLITE_PROVIDER_ID,
        "Hoplite",
        command_override.unwrap_or("hoplite"),
        vec!["acp".to_owned()],
    );
    spec.description = "Hoplite workspace coding agent via ACP".to_owned();
    spec.requires_configuration = true;
    spec.configured = configured;
    spec.workspace_only_catalog = true;
    spec
}

/// Returns all 11 built-in ACP provider specifications (5 core/vendor-specialized + 6 former
/// built-in plugin ACP providers).
pub fn builtin_acp_specs() -> Vec<AcpProviderSpec> {
    vec![
        copilot_spec(None),
        cursor_spec(None),
        kimi_spec(None),
        kiro_spec(None),
        trae_spec(None, None),
        antigravity_spec(None),
        mistral_vibe_spec(None),
        fx_spec(None, false),
        goose_spec(None, false),
        hermes_spec(None, false),
        hoplite_spec(None, false),
    ]
}

/// Instantiates all built-in ACP providers wired to an optional [`ManagedProcessLedger`].
pub fn builtin_acp_providers(ledger: Option<Arc<ManagedProcessLedger>>) -> Vec<Arc<AcpProvider>> {
    builtin_acp_specs()
        .into_iter()
        .map(|spec| Arc::new(AcpProvider::new(spec, ledger.clone())))
        .collect()
}

// ── Custom command providers (`extends: "acp"`) ──────────────────────────────

/// User-supplied configuration for a **Custom command provider** speaking ACP (`extends: "acp"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomAcpProviderConfig {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    /// Must be `"acp"`.
    pub extends: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub credentials_dir_env: Option<String>,
    #[serde(default)]
    pub workspace_only_catalog: bool,
    #[serde(default)]
    pub launch_wrap: Option<LaunchWrap>,
}

/// Errors returned while validating a [`CustomAcpProviderConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CustomAcpProviderError {
    #[error("Custom command provider '{0}' must set extends='acp'")]
    InvalidExtends(String),
    #[error("Custom command provider id '{0}' is invalid")]
    InvalidId(String),
    #[error("Custom command provider id '{0}' collides with a built-in provider")]
    ReservedId(String),
    #[error("Custom command provider '{0}' must specify a non-empty command")]
    MissingCommand(String),
}

impl CustomAcpProviderError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidExtends(_) => "invalid_custom_provider_extends",
            Self::InvalidId(_) => "invalid_custom_provider_id",
            Self::ReservedId(_) => "reserved_custom_provider_id",
            Self::MissingCommand(_) => "missing_custom_provider_command",
        }
    }
}

/// Validates and constructs an [`AcpProvider`] for a user-configured **Custom command provider**
/// (`extends: "acp"`).
pub fn build_custom_acp_provider(
    config: CustomAcpProviderConfig,
    ledger: Option<Arc<ManagedProcessLedger>>,
) -> Result<Arc<AcpProvider>, CustomAcpProviderError> {
    if config.extends.trim() != "acp" {
        return Err(CustomAcpProviderError::InvalidExtends(config.id));
    }
    let id = config.id.trim();
    let valid_id = !id.is_empty()
        && id.len() <= 64
        && id
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if !valid_id {
        return Err(CustomAcpProviderError::InvalidId(config.id));
    }
    if BUILTIN_ACP_IDS.contains(&id) {
        return Err(CustomAcpProviderError::ReservedId(id.to_owned()));
    }
    let command = config.command.trim();
    if command.is_empty() || command.contains('\0') {
        return Err(CustomAcpProviderError::MissingCommand(id.to_owned()));
    }

    let display_name = config
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(id)
        .to_owned();

    let mut spec = AcpProviderSpec::new(id, display_name, command, config.args);
    spec.env = config.env;
    spec.credentials_dir_env = config.credentials_dir_env;
    spec.workspace_only_catalog = config.workspace_only_catalog;
    spec.launch_wrap = config.launch_wrap;
    spec.is_custom_command = true;

    Ok(Arc::new(AcpProvider::new(spec, ledger)))
}
