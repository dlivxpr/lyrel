//! Two-stage Session RPC dispatcher covering all `19` Paseo `v0.22.4` domains (`288` in / `322` out).
//!
//! Stage 1 extracts `session.message` as an unbuffered [`Box<RawValue>`] via
//! [`crate::envelope::decode_inbound_envelope`] / [`crate::envelope::decode_outbound_envelope`].
//! Stage 2 reads the `"type"` discriminator **once** via [`read_session_type_tag`] and
//! dispatches through static `match` routing into boxed domain sub-enums so the outer
//! enum stack size stays compact (`<= 64` bytes) and `wasm32`-friendly.

pub mod access;
pub mod agents_timeline;
pub mod authentication;
pub mod browser_automation;
pub mod checkout_forge;
pub mod daemon;
pub mod deprecated_slash_compat;
pub mod directory_watch;
pub mod fs;
pub mod hosts_hub;
pub mod mcp_server;
pub mod plugins;
pub mod projects;
pub mod providers_usage;
pub mod schedules;
pub mod sync;
pub mod terminals;
pub mod tunnels;
pub mod voice_speech;
pub mod workflows;
pub mod workspaces;

use std::sync::LazyLock;

use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::validation::WireDecodeError;

/// Closed identifier for all `19` Paseo `v0.22.4` Session RPC domains.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionDomain {
    /// Daemon lifecycle, status, updates, config, subscriptions, and session `ping`/`pong`.
    Daemon,
    /// Project registry, icons, cloning, and project config RPCs.
    Projects,
    /// Workspaces, labels, recovery, archives, creation, setup, and scripts.
    Workspaces,
    /// Agents, timelines, subagents, background work, queue actions, and skills.
    AgentsTimeline,
    /// Checkout, git, diff subscriptions, stash, worktrees, and forge PR/search RPCs.
    CheckoutForge,
    /// Filesystem explorer, file subscriptions, edits, downloads, and uploads.
    Fs,
    /// Terminal sessions, input, capture, and rename RPCs.
    Terminals,
    /// Versioned sync collections (`agent.queue`, `workspace.archive`, `agent.archive`).
    Sync,
    /// Access policies, accounts, avatars, credentials, invitations, and sessions.
    Access,
    /// Authentication sources and interactive sign-in attempts.
    Authentication,
    /// Host directory, logical host links, routed frames, and **Hub** control/management.
    HostsHub,
    /// Tunnel providers, exposures, and network tunnel ticket minting.
    Tunnels,
    /// MCP server status, configuration, tokens, credentials, and OAuth approvals.
    McpServer,
    /// Browser host registration and reverse-RPC command execution.
    BrowserAutomation,
    /// Plugin catalog, lifecycle, registry, updates, RPC, and notifications.
    Plugins,
    /// Provider models, modes, snapshots, installations, secrets, and usage reports.
    ProvidersUsage,
    /// Voice audio chunks, dictation streaming, abort, and local speech models.
    VoiceSpeech,
    /// Active slash-named schedule RPCs (`schedule/*`).
    Schedules,
    /// Deprecated unimplemented slash-named compatibility RPCs (`chat/*`, `loop/*`).
    DeprecatedSlashCompat,
}

/// All `171` exact Paseo `v0.22.4` inbound wire tags across the 8 core domains.
pub static ALL_CORE_INBOUND_TAGS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut tags = Vec::with_capacity(171);
    tags.extend_from_slice(daemon::INBOUND_TAGS);
    tags.extend_from_slice(projects::INBOUND_TAGS);
    tags.extend_from_slice(workspaces::INBOUND_TAGS);
    tags.extend_from_slice(agents_timeline::INBOUND_TAGS);
    tags.extend_from_slice(checkout_forge::INBOUND_TAGS);
    tags.extend_from_slice(fs::INBOUND_TAGS);
    tags.extend_from_slice(terminals::INBOUND_TAGS);
    tags.extend_from_slice(sync::INBOUND_TAGS);
    tags
});

/// All `188` exact Paseo `v0.22.4` outbound wire tags across the 8 core domains.
pub static ALL_CORE_OUTBOUND_TAGS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut tags = Vec::with_capacity(188);
    tags.extend_from_slice(daemon::OUTBOUND_TAGS);
    tags.extend_from_slice(projects::OUTBOUND_TAGS);
    tags.extend_from_slice(workspaces::OUTBOUND_TAGS);
    tags.extend_from_slice(agents_timeline::OUTBOUND_TAGS);
    tags.extend_from_slice(checkout_forge::OUTBOUND_TAGS);
    tags.extend_from_slice(fs::OUTBOUND_TAGS);
    tags.extend_from_slice(terminals::OUTBOUND_TAGS);
    tags.extend_from_slice(sync::OUTBOUND_TAGS);
    tags
});

/// All `288` exact Paseo `v0.22.4` inbound wire tags across all `19` domains.
pub static ALL_INBOUND_TAGS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut tags = Vec::with_capacity(288);
    tags.extend_from_slice(&ALL_CORE_INBOUND_TAGS);
    tags.extend_from_slice(access::INBOUND_TAGS);
    tags.extend_from_slice(authentication::INBOUND_TAGS);
    tags.extend_from_slice(hosts_hub::INBOUND_TAGS);
    tags.extend_from_slice(tunnels::INBOUND_TAGS);
    tags.extend_from_slice(mcp_server::INBOUND_TAGS);
    tags.extend_from_slice(browser_automation::INBOUND_TAGS);
    tags.extend_from_slice(plugins::INBOUND_TAGS);
    tags.extend_from_slice(providers_usage::INBOUND_TAGS);
    tags.extend_from_slice(voice_speech::INBOUND_TAGS);
    tags.extend_from_slice(schedules::INBOUND_TAGS);
    tags.extend_from_slice(deprecated_slash_compat::INBOUND_TAGS);
    tags
});

/// All `322` exact Paseo `v0.22.4` outbound wire tags across all `19` domains.
pub static ALL_OUTBOUND_TAGS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    let mut tags = Vec::with_capacity(322);
    tags.extend_from_slice(&ALL_CORE_OUTBOUND_TAGS);
    tags.extend_from_slice(access::OUTBOUND_TAGS);
    tags.extend_from_slice(authentication::OUTBOUND_TAGS);
    tags.extend_from_slice(hosts_hub::OUTBOUND_TAGS);
    tags.extend_from_slice(tunnels::OUTBOUND_TAGS);
    tags.extend_from_slice(mcp_server::OUTBOUND_TAGS);
    tags.extend_from_slice(browser_automation::OUTBOUND_TAGS);
    tags.extend_from_slice(plugins::OUTBOUND_TAGS);
    tags.extend_from_slice(providers_usage::OUTBOUND_TAGS);
    tags.extend_from_slice(voice_speech::OUTBOUND_TAGS);
    tags.extend_from_slice(schedules::OUTBOUND_TAGS);
    tags.extend_from_slice(deprecated_slash_compat::OUTBOUND_TAGS);
    tags
});

/// Stage-2 inbound Session RPC message dispatched across all `19` Paseo `v0.22.4` domains.
///
/// Every domain payload is heap-allocated behind [`Box`] to keep the enum stack frame
/// compact across native and `wasm32-unknown-unknown` targets.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInboundMessage {
    /// Daemon & clients domain (`21` variants).
    Daemon(Box<daemon::DaemonInbound>),
    /// Projects domain (`13` variants).
    Projects(Box<projects::ProjectsInbound>),
    /// Workspaces domain (`32` variants).
    Workspaces(Box<workspaces::WorkspacesInbound>),
    /// Agents & Timeline domain (`45` variants).
    AgentsTimeline(Box<agents_timeline::AgentsTimelineInbound>),
    /// Checkout & Forge domain (`37` variants).
    CheckoutForge(Box<checkout_forge::CheckoutForgeInbound>),
    /// Files & FS domain (`10` variants).
    Fs(Box<fs::FsInbound>),
    /// Terminals domain (`10` variants).
    Terminals(Box<terminals::TerminalsInbound>),
    /// Sync collections domain (`3` variants).
    Sync(Box<sync::SyncInbound>),
    /// Access governance domain (`14` variants).
    Access(Box<access::AccessInbound>),
    /// Authentication domain (`7` variants).
    Authentication(Box<authentication::AuthenticationInbound>),
    /// Hosts & **Hub** domain (`16` variants).
    HostsHub(Box<hosts_hub::HostsHubInbound>),
    /// Tunnels domain (`5` variants).
    Tunnels(Box<tunnels::TunnelsInbound>),
    /// MCP server domain (`7` variants).
    McpServer(Box<mcp_server::McpServerInbound>),
    /// Browser automation domain (`2` variants).
    BrowserAutomation(Box<browser_automation::BrowserAutomationInbound>),
    /// Plugins domain (`19` variants).
    Plugins(Box<plugins::PluginsInbound>),
    /// Providers & usage domain (`15` variants).
    ProvidersUsage(Box<providers_usage::ProvidersUsageInbound>),
    /// Voice & speech domain (`11` variants).
    VoiceSpeech(Box<voice_speech::VoiceSpeechInbound>),
    /// Active schedules domain (`9` variants).
    Schedules(Box<schedules::SchedulesInbound>),
    /// Deprecated slash compatibility domain (`12` variants).
    DeprecatedSlashCompat(Box<deprecated_slash_compat::DeprecatedSlashCompatInbound>),
}

impl SessionInboundMessage {
    /// Returns the owning domain enum variant.
    pub const fn domain(&self) -> SessionDomain {
        match self {
            Self::Daemon(_) => SessionDomain::Daemon,
            Self::Projects(_) => SessionDomain::Projects,
            Self::Workspaces(_) => SessionDomain::Workspaces,
            Self::AgentsTimeline(_) => SessionDomain::AgentsTimeline,
            Self::CheckoutForge(_) => SessionDomain::CheckoutForge,
            Self::Fs(_) => SessionDomain::Fs,
            Self::Terminals(_) => SessionDomain::Terminals,
            Self::Sync(_) => SessionDomain::Sync,
            Self::Access(_) => SessionDomain::Access,
            Self::Authentication(_) => SessionDomain::Authentication,
            Self::HostsHub(_) => SessionDomain::HostsHub,
            Self::Tunnels(_) => SessionDomain::Tunnels,
            Self::McpServer(_) => SessionDomain::McpServer,
            Self::BrowserAutomation(_) => SessionDomain::BrowserAutomation,
            Self::Plugins(_) => SessionDomain::Plugins,
            Self::ProvidersUsage(_) => SessionDomain::ProvidersUsage,
            Self::VoiceSpeech(_) => SessionDomain::VoiceSpeech,
            Self::Schedules(_) => SessionDomain::Schedules,
            Self::DeprecatedSlashCompat(_) => SessionDomain::DeprecatedSlashCompat,
        }
    }

    /// Returns the exact wire `"type"` tag for this message.
    pub fn wire_type(&self) -> &'static str {
        match self {
            Self::Daemon(inner) => inner.wire_type(),
            Self::Projects(inner) => inner.wire_type(),
            Self::Workspaces(inner) => inner.wire_type(),
            Self::AgentsTimeline(inner) => inner.wire_type(),
            Self::CheckoutForge(inner) => inner.wire_type(),
            Self::Fs(inner) => inner.wire_type(),
            Self::Terminals(inner) => inner.wire_type(),
            Self::Sync(inner) => inner.wire_type(),
            Self::Access(inner) => inner.wire_type(),
            Self::Authentication(inner) => inner.wire_type(),
            Self::HostsHub(inner) => inner.wire_type(),
            Self::Tunnels(inner) => inner.wire_type(),
            Self::McpServer(inner) => inner.wire_type(),
            Self::BrowserAutomation(inner) => inner.wire_type(),
            Self::Plugins(inner) => inner.wire_type(),
            Self::ProvidersUsage(inner) => inner.wire_type(),
            Self::VoiceSpeech(inner) => inner.wire_type(),
            Self::Schedules(inner) => inner.wire_type(),
            Self::DeprecatedSlashCompat(inner) => inner.wire_type(),
        }
    }
}

impl Serialize for SessionInboundMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Daemon(inner) => inner.serialize(serializer),
            Self::Projects(inner) => inner.serialize(serializer),
            Self::Workspaces(inner) => inner.serialize(serializer),
            Self::AgentsTimeline(inner) => inner.serialize(serializer),
            Self::CheckoutForge(inner) => inner.serialize(serializer),
            Self::Fs(inner) => inner.serialize(serializer),
            Self::Terminals(inner) => inner.serialize(serializer),
            Self::Sync(inner) => inner.serialize(serializer),
            Self::Access(inner) => inner.serialize(serializer),
            Self::Authentication(inner) => inner.serialize(serializer),
            Self::HostsHub(inner) => inner.serialize(serializer),
            Self::Tunnels(inner) => inner.serialize(serializer),
            Self::McpServer(inner) => inner.serialize(serializer),
            Self::BrowserAutomation(inner) => inner.serialize(serializer),
            Self::Plugins(inner) => inner.serialize(serializer),
            Self::ProvidersUsage(inner) => inner.serialize(serializer),
            Self::VoiceSpeech(inner) => inner.serialize(serializer),
            Self::Schedules(inner) => inner.serialize(serializer),
            Self::DeprecatedSlashCompat(inner) => inner.serialize(serializer),
        }
    }
}

/// Stage-2 outbound Session RPC message dispatched across all `19` Paseo `v0.22.4` domains.
///
/// Every domain payload is heap-allocated behind [`Box`] to keep the enum stack frame
/// compact across native and `wasm32-unknown-unknown` targets.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionOutboundMessage {
    /// Daemon & clients domain (`23` variants).
    Daemon(Box<daemon::DaemonOutbound>),
    /// Projects domain (`14` variants).
    Projects(Box<projects::ProjectsOutbound>),
    /// Workspaces domain (`37` variants).
    Workspaces(Box<workspaces::WorkspacesOutbound>),
    /// Agents & Timeline domain (`51` variants).
    AgentsTimeline(Box<agents_timeline::AgentsTimelineOutbound>),
    /// Checkout & Forge domain (`37` variants).
    CheckoutForge(Box<checkout_forge::CheckoutForgeOutbound>),
    /// Files & FS domain (`11` variants).
    Fs(Box<fs::FsOutbound>),
    /// Terminals domain (`9` variants).
    Terminals(Box<terminals::TerminalsOutbound>),
    /// Sync collections domain (`6` variants).
    Sync(Box<sync::SyncOutbound>),
    /// Access governance domain (`15` variants).
    Access(Box<access::AccessOutbound>),
    /// Authentication domain (`9` variants).
    Authentication(Box<authentication::AuthenticationOutbound>),
    /// Hosts & **Hub** domain (`18` variants).
    HostsHub(Box<hosts_hub::HostsHubOutbound>),
    /// Tunnels domain (`6` variants).
    Tunnels(Box<tunnels::TunnelsOutbound>),
    /// MCP server domain (`9` variants).
    McpServer(Box<mcp_server::McpServerOutbound>),
    /// Browser automation domain (`2` variants).
    BrowserAutomation(Box<browser_automation::BrowserAutomationOutbound>),
    /// Plugins domain (`22` variants).
    Plugins(Box<plugins::PluginsOutbound>),
    /// Providers & usage domain (`19` variants).
    ProvidersUsage(Box<providers_usage::ProvidersUsageOutbound>),
    /// Voice & speech domain (`13` variants).
    VoiceSpeech(Box<voice_speech::VoiceSpeechOutbound>),
    /// Active schedules domain (`9` variants).
    Schedules(Box<schedules::SchedulesOutbound>),
    /// Deprecated slash compatibility domain (`12` variants).
    DeprecatedSlashCompat(Box<deprecated_slash_compat::DeprecatedSlashCompatOutbound>),
}

impl SessionOutboundMessage {
    /// Returns the owning domain enum variant.
    pub const fn domain(&self) -> SessionDomain {
        match self {
            Self::Daemon(_) => SessionDomain::Daemon,
            Self::Projects(_) => SessionDomain::Projects,
            Self::Workspaces(_) => SessionDomain::Workspaces,
            Self::AgentsTimeline(_) => SessionDomain::AgentsTimeline,
            Self::CheckoutForge(_) => SessionDomain::CheckoutForge,
            Self::Fs(_) => SessionDomain::Fs,
            Self::Terminals(_) => SessionDomain::Terminals,
            Self::Sync(_) => SessionDomain::Sync,
            Self::Access(_) => SessionDomain::Access,
            Self::Authentication(_) => SessionDomain::Authentication,
            Self::HostsHub(_) => SessionDomain::HostsHub,
            Self::Tunnels(_) => SessionDomain::Tunnels,
            Self::McpServer(_) => SessionDomain::McpServer,
            Self::BrowserAutomation(_) => SessionDomain::BrowserAutomation,
            Self::Plugins(_) => SessionDomain::Plugins,
            Self::ProvidersUsage(_) => SessionDomain::ProvidersUsage,
            Self::VoiceSpeech(_) => SessionDomain::VoiceSpeech,
            Self::Schedules(_) => SessionDomain::Schedules,
            Self::DeprecatedSlashCompat(_) => SessionDomain::DeprecatedSlashCompat,
        }
    }

    /// Returns the exact wire `"type"` tag for this message.
    pub fn wire_type(&self) -> &'static str {
        match self {
            Self::Daemon(inner) => inner.wire_type(),
            Self::Projects(inner) => inner.wire_type(),
            Self::Workspaces(inner) => inner.wire_type(),
            Self::AgentsTimeline(inner) => inner.wire_type(),
            Self::CheckoutForge(inner) => inner.wire_type(),
            Self::Fs(inner) => inner.wire_type(),
            Self::Terminals(inner) => inner.wire_type(),
            Self::Sync(inner) => inner.wire_type(),
            Self::Access(inner) => inner.wire_type(),
            Self::Authentication(inner) => inner.wire_type(),
            Self::HostsHub(inner) => inner.wire_type(),
            Self::Tunnels(inner) => inner.wire_type(),
            Self::McpServer(inner) => inner.wire_type(),
            Self::BrowserAutomation(inner) => inner.wire_type(),
            Self::Plugins(inner) => inner.wire_type(),
            Self::ProvidersUsage(inner) => inner.wire_type(),
            Self::VoiceSpeech(inner) => inner.wire_type(),
            Self::Schedules(inner) => inner.wire_type(),
            Self::DeprecatedSlashCompat(inner) => inner.wire_type(),
        }
    }
}

impl Serialize for SessionOutboundMessage {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Daemon(inner) => inner.serialize(serializer),
            Self::Projects(inner) => inner.serialize(serializer),
            Self::Workspaces(inner) => inner.serialize(serializer),
            Self::AgentsTimeline(inner) => inner.serialize(serializer),
            Self::CheckoutForge(inner) => inner.serialize(serializer),
            Self::Fs(inner) => inner.serialize(serializer),
            Self::Terminals(inner) => inner.serialize(serializer),
            Self::Sync(inner) => inner.serialize(serializer),
            Self::Access(inner) => inner.serialize(serializer),
            Self::Authentication(inner) => inner.serialize(serializer),
            Self::HostsHub(inner) => inner.serialize(serializer),
            Self::Tunnels(inner) => inner.serialize(serializer),
            Self::McpServer(inner) => inner.serialize(serializer),
            Self::BrowserAutomation(inner) => inner.serialize(serializer),
            Self::Plugins(inner) => inner.serialize(serializer),
            Self::ProvidersUsage(inner) => inner.serialize(serializer),
            Self::VoiceSpeech(inner) => inner.serialize(serializer),
            Self::Schedules(inner) => inner.serialize(serializer),
            Self::DeprecatedSlashCompat(inner) => inner.serialize(serializer),
        }
    }
}

#[derive(Deserialize)]
struct SessionTag<'a> {
    #[serde(rename = "type")]
    tag: Option<&'a str>,
}

/// Reads the `"type"` discriminator from a raw session JSON payload once.
pub fn read_session_type_tag(raw_json: &str) -> Result<&str, WireDecodeError> {
    let header: SessionTag<'_> = serde_json::from_str(raw_json)
        .map_err(|err| WireDecodeError::malformed(err.to_string()))?;
    header
        .tag
        .ok_or_else(|| WireDecodeError::malformed("missing or non-string 'type' field"))
}

/// Stage-2 decoder consuming a [`RawValue`] produced by [`crate::envelope::WsInboundEnvelope::Session`].
pub fn decode_session_inbound_raw(
    raw: &RawValue,
) -> Result<SessionInboundMessage, WireDecodeError> {
    decode_session_inbound_json(raw.get())
}

/// Stage-2 decoder consuming a [`RawValue`] produced by [`crate::envelope::WsOutboundEnvelope::Session`].
pub fn decode_session_outbound_raw(
    raw: &RawValue,
) -> Result<SessionOutboundMessage, WireDecodeError> {
    decode_session_outbound_json(raw.get())
}

/// Decodes a raw JSON session inbound message by reading `"type"` once and dispatching statically.
pub fn decode_session_inbound_json(
    raw_json: &str,
) -> Result<SessionInboundMessage, WireDecodeError> {
    let tag = read_session_type_tag(raw_json)?;

    // Check Sync first so its 3 collection triplets never collide with Agents/Workspaces.
    if let Some(msg) = sync::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Sync(Box::new(msg)));
    }
    if let Some(msg) = daemon::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Daemon(Box::new(msg)));
    }
    if let Some(msg) = projects::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Projects(Box::new(msg)));
    }
    if let Some(msg) = workspaces::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Workspaces(Box::new(msg)));
    }
    if let Some(msg) = agents_timeline::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::AgentsTimeline(Box::new(msg)));
    }
    if let Some(msg) = checkout_forge::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::CheckoutForge(Box::new(msg)));
    }
    if let Some(msg) = fs::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Fs(Box::new(msg)));
    }
    if let Some(msg) = terminals::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Terminals(Box::new(msg)));
    }
    if let Some(msg) = access::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Access(Box::new(msg)));
    }
    if let Some(msg) = authentication::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Authentication(Box::new(msg)));
    }
    if let Some(msg) = hosts_hub::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::HostsHub(Box::new(msg)));
    }
    if let Some(msg) = tunnels::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Tunnels(Box::new(msg)));
    }
    if let Some(msg) = mcp_server::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::McpServer(Box::new(msg)));
    }
    if let Some(msg) = browser_automation::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::BrowserAutomation(Box::new(msg)));
    }
    if let Some(msg) = plugins::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Plugins(Box::new(msg)));
    }
    if let Some(msg) = providers_usage::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::ProvidersUsage(Box::new(msg)));
    }
    if let Some(msg) = voice_speech::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::VoiceSpeech(Box::new(msg)));
    }
    if let Some(msg) = schedules::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::Schedules(Box::new(msg)));
    }
    if let Some(msg) = deprecated_slash_compat::decode_inbound(tag, raw_json)? {
        return Ok(SessionInboundMessage::DeprecatedSlashCompat(Box::new(msg)));
    }

    Err(WireDecodeError::unknown_variant(tag))
}

/// Decodes a raw JSON session outbound message by reading `"type"` once and dispatching statically.
pub fn decode_session_outbound_json(
    raw_json: &str,
) -> Result<SessionOutboundMessage, WireDecodeError> {
    let tag = read_session_type_tag(raw_json)?;

    // Check Sync first so its 3 collection triplets never collide with Agents/Workspaces.
    if let Some(msg) = sync::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Sync(Box::new(msg)));
    }
    if let Some(msg) = daemon::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Daemon(Box::new(msg)));
    }
    if let Some(msg) = projects::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Projects(Box::new(msg)));
    }
    if let Some(msg) = workspaces::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Workspaces(Box::new(msg)));
    }
    if let Some(msg) = agents_timeline::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::AgentsTimeline(Box::new(msg)));
    }
    if let Some(msg) = checkout_forge::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::CheckoutForge(Box::new(msg)));
    }
    if let Some(msg) = fs::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Fs(Box::new(msg)));
    }
    if let Some(msg) = terminals::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Terminals(Box::new(msg)));
    }
    if let Some(msg) = access::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Access(Box::new(msg)));
    }
    if let Some(msg) = authentication::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Authentication(Box::new(msg)));
    }
    if let Some(msg) = hosts_hub::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::HostsHub(Box::new(msg)));
    }
    if let Some(msg) = tunnels::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Tunnels(Box::new(msg)));
    }
    if let Some(msg) = mcp_server::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::McpServer(Box::new(msg)));
    }
    if let Some(msg) = browser_automation::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::BrowserAutomation(Box::new(msg)));
    }
    if let Some(msg) = plugins::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Plugins(Box::new(msg)));
    }
    if let Some(msg) = providers_usage::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::ProvidersUsage(Box::new(msg)));
    }
    if let Some(msg) = voice_speech::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::VoiceSpeech(Box::new(msg)));
    }
    if let Some(msg) = schedules::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::Schedules(Box::new(msg)));
    }
    if let Some(msg) = deprecated_slash_compat::decode_outbound(tag, raw_json)? {
        return Ok(SessionOutboundMessage::DeprecatedSlashCompat(Box::new(msg)));
    }

    Err(WireDecodeError::unknown_variant(tag))
}
