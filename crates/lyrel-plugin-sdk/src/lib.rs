//! Official Rust server-side SDK for Lyrel native plugins.
//!
//! Wraps the language-agnostic length-prefixed JSON control + raw binary stdio/IPC
//! protocol (`kind = 0x01` JSON envelope, `kind = 0x02` `PluginFrame` `0x20`–`0x22`),
//! enforces the top-level-only binary payload rule, exposes all 27 lifecycle hooks,
//! and provides descriptors/traits for every server extension point.

pub mod context;
pub mod extensions;
pub mod frame;
pub mod hooks;
pub mod protocol;
pub mod runtime;

pub use bytes::Bytes;
pub use context::{LyrelHandle, PluginContext};
pub use extensions::{
    AGENT_TOOL_RPC_PREFIX, AccessAuthenticator, AccessAuthenticatorDescriptor, AgentProvider,
    AgentProviderCapability, AgentProviderDescriptor, AgentTool, AgentToolDescriptor,
    AgentToolResult, AuthenticationSource, AuthenticationSourceDescriptor,
    DEFAULT_WORKTREE_MANAGER_TIMEOUT_SECS, MAX_AGENT_TOOL_NAME_LEN,
    PLUGIN_PROVIDER_PROTOCOL_VERSION, PluginNotificationInput, PluginRegistration,
    ProviderCatalogRefreshPolicy, TunnelProvider, TunnelProviderDescriptor, UsageSource,
    UsageSourceDescriptor, WorktreeManager, WorktreeManagerDescriptor, is_valid_agent_tool_name,
};
pub use frame::{
    IPC_KIND_BINARY, IPC_KIND_CONTROL_JSON, IpcFrame, IpcFrameError, MAX_IPC_FRAME_BYTES,
    read_ipc_frame, validate_plugin_value, write_ipc_frame,
};
pub use hooks::{HookDecision, LaunchWrap, PluginHookName, PluginHookTiming};
pub use lyrel_protocol::binary::plugin::{PluginFrame, PluginFrameError, PluginValue};
pub use lyrel_protocol::plugin_manifest::{
    PLUGIN_MANIFEST_FILENAME, PROTECTED_BUILTIN_PLUGIN_IDS, PluginManifest,
    is_protected_builtin_plugin_id, parse_plugin_manifest,
};
pub use lyrel_protocol::session::plugins::PluginLogLevel;
pub use protocol::{
    HostInfo, IpcControlMessage, PLUGIN_IPC_PROTOCOL_VERSION, PluginSdkError, PluginSettingError,
    PluginSettingsState, RpcCaller,
};
pub use runtime::{PluginHandler, PluginServer, SdkError};
