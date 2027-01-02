//! Tool group definitions, visibility filters, hard-exclusion lists, and external MCP
//! permission projection policy.

use std::collections::BTreeSet;

use lyrel_protocol::envelope::DaemonPermission;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical hard-excluded agent-only tool names that must NEVER appear on external `/mcp`,
/// regardless of the caller's token permissions.
pub const EXTERNAL_HARD_EXCLUDED_TOOLS: &[&str] = &[
    // Voice
    "speak",
    // Browser (all 23)
    "browser_list_hosts",
    "browser_list_tabs",
    "browser_new_tab",
    "browser_snapshot",
    "browser_click",
    "browser_fill",
    "browser_wait",
    "browser_type",
    "browser_keypress",
    "browser_navigate",
    "browser_back",
    "browser_forward",
    "browser_reload",
    "browser_screenshot",
    "browser_upload",
    "browser_hover",
    "browser_select",
    "browser_drag",
    "browser_logs",
    "browser_evaluate",
    "browser_scroll",
    "browser_resize",
    "browser_close_tab",
    // Heartbeats
    "create_heartbeat",
    "delete_heartbeat",
    // Agent-only orchestration subscriptions
    "subscribe_agent",
    "unsubscribe_agent",
    "list_agent_subscriptions",
    // Change-request watches
    "subscribe_change_request",
    "unsubscribe_change_request",
];

/// Legacy Lyrel tool names retained only for internal agent/schedule tests; NEVER exposed on external `/mcp`.
const LEGACY_EXTERNAL_EXCLUDED_TOOLS: &[&str] = &[
    "voice_speak",
    "voice_stop",
    "orchestration_spawn_agent",
    "orchestration_send_message",
    "orchestration_internal_state",
    "schedules_list",
    "schedules_inspect",
    "schedules_logs",
    "schedules_create",
    "schedules_update",
    "schedules_pause",
    "schedules_resume",
    "schedules_delete",
    "schedules_run_once",
    "change_requests_get",
    "change_requests_list",
];

/// Returns `true` if a tool must ALWAYS be excluded from the external `/mcp` surface.
pub fn is_external_tool_hard_excluded(name: &str, group: ToolGroup) -> bool {
    matches!(group, ToolGroup::Voice | ToolGroup::Browser)
        || EXTERNAL_HARD_EXCLUDED_TOOLS.contains(&name)
        || LEGACY_EXTERNAL_EXCLUDED_TOOLS.contains(&name)
}

/// Required [`DaemonPermission`] for invoking `tool` through the external `/mcp` surface.
pub fn external_tool_required_permission(tool: &ToolDefinition) -> Option<DaemonPermission> {
    if tool.internal_only || is_external_tool_hard_excluded(&tool.name, tool.group) {
        return None;
    }
    if let Some(perm) = tool.required_permission {
        return Some(perm);
    }
    Some(match tool.group {
        ToolGroup::ChangeRequests | ToolGroup::Voice | ToolGroup::Browser => return None,
        ToolGroup::Schedules => DaemonPermission::AutomationManage,
        ToolGroup::Orchestration => DaemonPermission::WorkspaceWrite,
    })
}

/// Canonical Lyrel tool groups exposed through [`LyrelToolCatalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolGroup {
    Voice,
    Browser,
    Orchestration,
    Schedules,
    ChangeRequests,
}

impl ToolGroup {
    /// Wire identifier for this tool group.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Voice => "voice",
            Self::Browser => "browser",
            Self::Orchestration => "orchestration",
            Self::Schedules => "schedules",
            Self::ChangeRequests => "changeRequests",
        }
    }

    /// Parses a group name (`voice`, `browser`, `orchestration`, `schedules`, `changeRequests`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "voice" => Some(Self::Voice),
            "browser" => Some(Self::Browser),
            "orchestration" => Some(Self::Orchestration),
            "schedules" => Some(Self::Schedules),
            "changeRequests" => Some(Self::ChangeRequests),
            _ => None,
        }
    }
}

/// One tool definition in the single-source-of-truth [`LyrelToolCatalog`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub group: ToolGroup,
    pub description: String,
    pub input_schema: Value,
    /// When `true`, exposed only to internal sessions (`ToolFilter::internal == true`).
    #[serde(default)]
    pub internal_only: bool,
    /// Optional explicit permission required on external `/mcp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_permission: Option<DaemonPermission>,
    /// Native loader hint (e.g. `"essential"` for OMP native tool injection).
    pub load_mode: String,
}

/// Visibility filter applied when projecting [`LyrelToolCatalog`] for an agent session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolFilter {
    /// Master switch: when `false`, NO Lyrel tools are exposed.
    #[serde(default = "default_true")]
    pub paseo_tools: bool,
    /// Enables `internal_only` tools when `true`.
    #[serde(default)]
    pub internal: bool,
    /// Optional explicit allowlist of tool groups. `None` means all groups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_groups: Option<BTreeSet<ToolGroup>>,
}

const fn default_true() -> bool {
    true
}

impl Default for ToolFilter {
    fn default() -> Self {
        Self {
            paseo_tools: true,
            internal: false,
            allowed_groups: None,
        }
    }
}

/// Returns a copy of `filter` with [`ToolGroup::Browser`] removed.
pub fn disable_browser_tools_filter(filter: &ToolFilter) -> ToolFilter {
    let mut allowed = match filter.allowed_groups {
        Some(ref set) => set.clone(),
        None => [
            ToolGroup::Voice,
            ToolGroup::Orchestration,
            ToolGroup::Schedules,
            ToolGroup::ChangeRequests,
        ]
        .into_iter()
        .collect(),
    };
    allowed.remove(&ToolGroup::Browser);
    ToolFilter {
        paseo_tools: filter.paseo_tools,
        internal: filter.internal,
        allowed_groups: Some(allowed),
    }
}
