//! Server-side extension point descriptors and Rust registration traits.
//!
//! Covers: `AgentProvider` (protocol v1, 21 standard capabilities), `WorktreeManager` (`120s`
//! default timeout), `TunnelProvider`, `AuthenticationSource`, `AccessAuthenticator`,
//! `UsageSource` (read-only, no hooks), and plugin notifications.

use lyrel_protocol::session::authentication::AuthenticationMethod;
use lyrel_protocol::session::plugins::{
    PluginNotificationLevel, PluginNotificationPayload, PluginValidationError,
};
use lyrel_protocol::session::tunnels::TunnelStability;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::hooks::PluginHookName;

/// Plugin `AgentProvider` protocol version required by Lyrel.
pub const PLUGIN_PROVIDER_PROTOCOL_VERSION: u32 = 1;

/// Default single-operation timeout for plugin `WorktreeManager` calls (`120s`).
pub const DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS: u64 = 120;

/// All 21 standard `AgentProvider` capability identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AgentProviderCapability {
    /// `prompt.message`
    #[serde(rename = "prompt.message")]
    PromptMessage,
    /// `prompt.command`
    #[serde(rename = "prompt.command")]
    PromptCommand,
    /// `prompt.image`
    #[serde(rename = "prompt.image")]
    PromptImage,
    /// `prompt.output_schema`
    #[serde(rename = "prompt.output_schema")]
    PromptOutputSchema,
    /// `prompt.steer`
    #[serde(rename = "prompt.steer")]
    PromptSteer,
    /// `session.can_stop_runtime`
    #[serde(rename = "session.can_stop_runtime")]
    SessionCanStopRuntime,
    /// `session.archive`
    #[serde(rename = "session.archive")]
    SessionArchive,
    /// `session.configure`
    #[serde(rename = "session.configure")]
    SessionConfigure,
    /// `session.launch_wrap`
    #[serde(rename = "session.launch_wrap")]
    SessionLaunchWrap,
    /// `session.list`
    #[serde(rename = "session.list")]
    SessionList,
    /// `session.metrics`
    #[serde(rename = "session.metrics")]
    SessionMetrics,
    /// `session.persistence`
    #[serde(rename = "session.persistence")]
    SessionPersistence,
    /// `session.revert.both`
    #[serde(rename = "session.revert.both")]
    SessionRevertBoth,
    /// `session.revert.conversation`
    #[serde(rename = "session.revert.conversation")]
    SessionRevertConversation,
    /// `session.revert.files`
    #[serde(rename = "session.revert.files")]
    SessionRevertFiles,
    /// `session.subsession`
    #[serde(rename = "session.subsession")]
    SessionSubsession,
    /// `session.unarchive`
    #[serde(rename = "session.unarchive")]
    SessionUnarchive,
    /// `permission`
    #[serde(rename = "permission")]
    Permission,
    /// `permission.tool_policy`
    #[serde(rename = "permission.tool_policy")]
    PermissionToolPolicy,
    /// `request.cancel`
    #[serde(rename = "request.cancel")]
    RequestCancel,
    /// `timeline.plugin`
    #[serde(rename = "timeline.plugin")]
    TimelinePlugin,
}

impl AgentProviderCapability {
    /// Complete matrix of all 21 standard capabilities.
    pub const ALL: [Self; 21] = [
        Self::PromptMessage,
        Self::PromptCommand,
        Self::PromptImage,
        Self::PromptOutputSchema,
        Self::PromptSteer,
        Self::SessionCanStopRuntime,
        Self::SessionArchive,
        Self::SessionConfigure,
        Self::SessionLaunchWrap,
        Self::SessionList,
        Self::SessionMetrics,
        Self::SessionPersistence,
        Self::SessionRevertBoth,
        Self::SessionRevertConversation,
        Self::SessionRevertFiles,
        Self::SessionSubsession,
        Self::SessionUnarchive,
        Self::Permission,
        Self::PermissionToolPolicy,
        Self::RequestCancel,
        Self::TimelinePlugin,
    ];

    /// Returns the exact dotted capability wire string.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::PromptMessage => "prompt.message",
            Self::PromptCommand => "prompt.command",
            Self::PromptImage => "prompt.image",
            Self::PromptOutputSchema => "prompt.output_schema",
            Self::PromptSteer => "prompt.steer",
            Self::SessionCanStopRuntime => "session.can_stop_runtime",
            Self::SessionArchive => "session.archive",
            Self::SessionConfigure => "session.configure",
            Self::SessionLaunchWrap => "session.launch_wrap",
            Self::SessionList => "session.list",
            Self::SessionMetrics => "session.metrics",
            Self::SessionPersistence => "session.persistence",
            Self::SessionRevertBoth => "session.revert.both",
            Self::SessionRevertConversation => "session.revert.conversation",
            Self::SessionRevertFiles => "session.revert.files",
            Self::SessionSubsession => "session.subsession",
            Self::SessionUnarchive => "session.unarchive",
            Self::Permission => "permission",
            Self::PermissionToolPolicy => "permission.tool_policy",
            Self::RequestCancel => "request.cancel",
            Self::TimelinePlugin => "timeline.plugin",
        }
    }
}

/// Catalog refresh policy advertised by a plugin `AgentProvider`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderCatalogRefreshPolicy {
    /// Refresh model/mode catalogs in the background.
    Background,
    /// Refresh model/mode catalogs only when explicitly requested.
    OnDemand,
}

/// Registration descriptor for a plugin-provided `AgentProvider` (protocol v1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProviderDescriptor {
    /// Protocol version (must equal [`PLUGIN_PROVIDER_PROTOCOL_VERSION`]).
    pub protocol_version: u32,
    /// Unique provider identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Declared subset of the 21 standard capabilities.
    pub capabilities: Vec<AgentProviderCapability>,
    /// Catalog refresh policy.
    pub catalog_refresh: ProviderCatalogRefreshPolicy,
    /// Whether the provider requires explicit user configuration before use.
    #[serde(default)]
    pub requires_configuration: bool,
    /// Whether multiple configured instances are supported.
    #[serde(default)]
    pub multi_instance: bool,
    /// Optional cache key distinguishing catalog snapshots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_key: Option<String>,
}

/// Registration descriptor for a plugin-provided `WorktreeManager`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeManagerDescriptor {
    /// Unique worktree manager identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Whether custom `remove` is implemented (falls back to built-in Git when declined).
    #[serde(default)]
    pub supports_remove: bool,
    /// Whether custom `restore` is implemented (falls back to built-in Git when declined).
    #[serde(default)]
    pub supports_restore: bool,
    /// Single-operation timeout in seconds (defaults to `120`).
    #[serde(default = "default_worktree_timeout_secs")]
    pub timeout_secs: u64,
}

const fn default_worktree_timeout_secs() -> u64 {
    DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS
}

/// Registration descriptor for a plugin-provided `TunnelProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelProviderDescriptor {
    /// Unique tunnel provider identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional documentation URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs_url: Option<String>,
    /// URL stability characteristic (`ephemeral` or `stable`).
    pub stability: TunnelStability,
}

/// Registration descriptor for a plugin-provided `AuthenticationSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthenticationSourceDescriptor {
    /// Unique authentication source identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Supported interactive login methods.
    pub methods: Vec<AuthenticationMethod>,
}

/// Registration descriptor for a plugin-provided `AccessAuthenticator`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessAuthenticatorDescriptor {
    /// Unique access authenticator identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Optional description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Registration descriptor for a read-only plugin-provided `UsageSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSourceDescriptor {
    /// Unique usage source identifier.
    pub id: String,
    /// Human-readable display label.
    pub label: String,
    /// Optional icon identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether this source is enabled by default when **Check usage** is on.
    #[serde(default)]
    pub default_enabled: bool,
}

/// Notification payload emitted by a plugin over IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginNotificationInput {
    /// Notification title (`<= 160` characters).
    pub title: String,
    /// Optional notification body (`<= 500` characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// Optional dedupe key (`<= 128` characters, `60s` window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Optional severity level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<PluginNotificationLevel>,
    /// Optional navigation target JSON (`<= 1024` UTF-8 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Value>,
    /// Optional metadata JSON (`<= 1024` UTF-8 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl PluginNotificationInput {
    /// Validates this notification against the daemon's length and byte caps.
    pub fn validate(&self, plugin_id: &str) -> Result<(), PluginValidationError> {
        PluginNotificationPayload {
            plugin_id: plugin_id.to_owned(),
            title: self.title.clone(),
            body: self.body.clone(),
            key: self.key.clone(),
            level: self.level,
            open: self.open.clone(),
            data: self.data.clone(),
            timestamp: None,
        }
        .validate()
    }
}

/// Reserved IPC RPC method prefix for plugin-provided `AgentTool` invocations.
pub const AGENT_TOOL_RPC_PREFIX: &str = "__lyrel.agent_tool.";

/// Maximum length for an `AgentTool` identifier.
pub const MAX_AGENT_TOOL_NAME_LEN: usize = 64;

/// Validates an `AgentTool` name against `^[a-z][a-z0-9_]*$` and length `<= 64`.
pub fn is_valid_agent_tool_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_AGENT_TOOL_NAME_LEN {
        return false;
    }
    let bytes = name.as_bytes();
    bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Descriptor for a plugin-provided `AgentTool` exposed to agent turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolDescriptor {
    /// Tool identifier (`^[a-z][a-z0-9_]*$`, max 64 chars).
    pub name: String,
    /// Optional display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Human/LLM-readable tool description.
    pub description: String,
    /// JSON Schema for tool input arguments.
    pub input_schema: Value,
}

/// Structured result returned by executing a plugin `AgentTool`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentToolResult {
    /// Optional plain text result rendered to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Optional structured JSON content returned to the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// Whether this result represents a tool-level error.
    #[serde(default)]
    pub is_error: bool,
}

/// Trait implemented by plugin-provided custom **Agent tools**.
pub trait AgentTool {
    /// Returns the static descriptor declaring name, description, and JSON Schema.
    fn descriptor(&self) -> AgentToolDescriptor;
}

/// Complete registration manifest advertised by a plugin during `PluginHello`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginRegistration {
    /// Registered JSON and binary RPC method names.
    #[serde(default)]
    pub rpc_methods: Vec<String>,
    /// Registered subscription method names.
    #[serde(default)]
    pub subscription_methods: Vec<String>,
    /// Registered lifecycle hooks.
    #[serde(default)]
    pub hooks: Vec<PluginHookName>,
    /// Registered `AgentProvider` descriptors (protocol v1).
    #[serde(default)]
    pub agent_providers: Vec<AgentProviderDescriptor>,
    /// Registered `AgentTool` descriptors exposed to agent sessions.
    #[serde(default)]
    pub agent_tools: Vec<AgentToolDescriptor>,
    /// Registered `WorktreeManager` descriptors.
    #[serde(default)]
    pub worktree_managers: Vec<WorktreeManagerDescriptor>,
    /// Registered `TunnelProvider` descriptors.
    #[serde(default)]
    pub tunnel_providers: Vec<TunnelProviderDescriptor>,
    /// Registered `AuthenticationSource` descriptors.
    #[serde(default)]
    pub authentication_sources: Vec<AuthenticationSourceDescriptor>,
    /// Registered `AccessAuthenticator` descriptors.
    #[serde(default)]
    pub access_authenticators: Vec<AccessAuthenticatorDescriptor>,
    /// Registered read-only `UsageSource` descriptors.
    #[serde(default)]
    pub usage_sources: Vec<UsageSourceDescriptor>,
    /// Whether this plugin may emit notifications via `PluginNotificationDispatcher`.
    #[serde(default)]
    pub notifications: bool,
}

/// Trait implemented by plugin-provided custom **Agent providers**.
pub trait AgentProvider {
    /// Returns the static descriptor declaring protocol v1 and capabilities.
    fn descriptor(&self) -> AgentProviderDescriptor;
}

/// Trait implemented by plugin-provided **Worktree** managers.
pub trait WorktreeManager {
    /// Returns the static descriptor declaring supported lifecycle operations.
    fn descriptor(&self) -> WorktreeManagerDescriptor;
}

/// Trait implemented by plugin-provided **Tunnel** providers.
pub trait TunnelProvider {
    /// Returns the static descriptor declaring stability and metadata.
    fn descriptor(&self) -> TunnelProviderDescriptor;
}

/// Trait implemented by plugin-provided **Authentication** sources.
pub trait AuthenticationSource {
    /// Returns the static descriptor listing supported login methods.
    fn descriptor(&self) -> AuthenticationSourceDescriptor;
}

/// Trait implemented by plugin-provided **Access** authenticators (5-step admission step ②).
pub trait AccessAuthenticator {
    /// Returns the static descriptor for this access authenticator.
    fn descriptor(&self) -> AccessAuthenticatorDescriptor;
}

/// Trait implemented by plugin-provided read-only **Usage** sources.
pub trait UsageSource {
    /// Returns the static descriptor for this read-only usage source.
    fn descriptor(&self) -> UsageSourceDescriptor;
}
