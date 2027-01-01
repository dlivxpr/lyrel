//! Unified `LyrelToolCatalog`, per-agent MCP token registry, and HTTP MCP adapter logic
//! shared between native-tool providers and the `/_internal/mcp/agents` fallback endpoint.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use axum::extract::ws::Message as WsMessage;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::limits::{MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, WS_PROTOCOL_VERSION};
use lyrel_protocol::session::hosts_hub::{
    HostsRouteCloseRequest, HostsRouteFrameRequest, HostsRouteOpenRequest,
};
use lyrel_protocol::session::legacy_slash::{ScheduleCadence, ScheduleStatus, ScheduleTarget};
use lyrel_protocol::session::mcp_server::McpServerAuthKind;

use crate::access::AccessService;
use crate::agent_manager::{AgentConfigPatch, AgentManager, CreateAgentInput, SendMessageOutcome};
use crate::agent_timeline::{TimelineFetchDirection, TimelineFetchOptions};
use crate::agent_types::{
    AgentPromptInput, AgentStatus, McpSessionEndpoint, PermissionResponse, ToolPolicy,
    ToolPolicyDecision, UnmatchedToolPolicy, normalize_provider_id,
};
use crate::browser_tools::BrowserHostRegistry;
use crate::connected_hosts::ConnectedHostsService;
use crate::daemon_config::DaemonConfigStore;
use crate::forge::ForgeRegistry;
use crate::heartbeat::{CreateHeartbeatInput, HeartbeatStore};
use crate::owned_subscriptions::SourceId;
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::schedules::{
    CreateScheduleInput, ScheduleService, UpdateScheduleInput, execute_schedule_tool,
};
use crate::terminal_service::{CreateDaemonTerminalParams, TerminalService};
use crate::workspace_scripts::WorkspaceScriptManager;
use crate::workspaces::WorkspaceRegistry;
use crate::worktrees::{
    BranchAction, CreateWorkspaceOptions, WorkspaceIsolation, archive_workspace_safe,
    create_workspace as create_managed_workspace,
};
use crate::ws_access_rpc::AccessCallerContext;
use crate::ws_transport::OutboundSender;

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

/// Authenticated caller identity for external `/mcp` JSON-RPC requests.
///
/// Carries only the external credential's own granted permissions — never daemon owner rights.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalMcpCaller {
    /// Credential identifier, or `None` when both auth toggles are disabled.
    pub credential_id: Option<String>,
    /// Authentication kind (`token` or `oauth`), or `None` when auth is disabled.
    pub auth_kind: Option<McpServerAuthKind>,
    /// Explicit additive permissions granted to this external caller.
    pub permissions: Vec<DaemonPermission>,
}

/// Execution handler invoked when an authorized external `/mcp` `tools/call` executes.
///
/// When `target_server_id` is `Some(...)`, the call targets a **Connected host** and MUST
/// enforce `caller.permissions` only — never escalate to daemon owner permissions.
pub type ExternalToolExecutor = Arc<
    dyn Fn(&ExternalMcpCaller, Option<&str>, &str, Value) -> Result<Value, String> + Send + Sync,
>;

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

/// Execution handler invoked when an authorized `tools/call` passes [`ToolPolicy`].
pub type ToolExecutor =
    Arc<dyn Fn(&AgentMcpBinding, &str, Value) -> Result<Value, String> + Send + Sync>;

/// Execution handler invoked for `ToolGroup::Schedules` tools when wired to a live
/// [`crate::schedules::ScheduleService`].
pub type ScheduleToolExecutor = Arc<dyn Fn(&str, Value) -> Result<Value, String> + Send + Sync>;

/// Asynchronous execution handler invoked for async-capable tools (such as browser reverse RPCs).
pub type AsyncToolExecutor = Arc<
    dyn Fn(
            AgentMcpBinding,
            String,
            Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, ToolCallError>> + Send>>
        + Send
        + Sync,
>;

/// Asynchronous execution handler invoked when an authorized external `/mcp` `tools/call` executes.
pub type AsyncExternalToolExecutor = Arc<
    dyn Fn(
            ExternalMcpCaller,
            Option<String>,
            String,
            Value,
        ) -> Pin<Box<dyn Future<Output = Result<Value, ToolCallError>> + Send>>
        + Send
        + Sync,
>;

/// Pre-archive cleanup hook invoked before MCP `archive_workspace` archives/removes a workspace
/// directory so running scripts, PTYs, and filesystem watchers release handles cleanly.
pub type PreArchiveCleanupFn =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;

/// Single-source-of-truth tool catalog consumed by native-tool providers,
/// `/_internal/mcp/agents`, and the permission-projected external `/mcp` endpoint.
#[derive(Clone)]
pub struct LyrelToolCatalog {
    tools: Vec<ToolDefinition>,
    executor: ToolExecutor,
    async_executor: Option<AsyncToolExecutor>,
    external_executor: Option<ExternalToolExecutor>,
    async_external_executor: Option<AsyncExternalToolExecutor>,
    live_executor: Arc<OnceLock<ToolExecutor>>,
    live_async_executor: Arc<OnceLock<AsyncToolExecutor>>,
    live_external_executor: Arc<OnceLock<ExternalToolExecutor>>,
    live_async_external_executor: Arc<OnceLock<AsyncExternalToolExecutor>>,
    schedule_executor: Arc<OnceLock<ScheduleToolExecutor>>,
    pre_archive_cleanup: Arc<OnceLock<PreArchiveCleanupFn>>,
    runtime_pre_archive_cleanup: Arc<OnceLock<Arc<OnceLock<PreArchiveCleanupFn>>>>,
}

impl std::fmt::Debug for LyrelToolCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LyrelToolCatalog")
            .field("tool_count", &self.tools.len())
            .finish()
    }
}

/// Service dependencies injected into [`build_live_tool_catalog`].
pub struct LiveToolCatalogDeps {
    pub browser_tools: Arc<BrowserHostRegistry>,
    pub schedules: Arc<ScheduleService>,
    pub agents: Arc<AgentManager>,
    pub workspaces: Arc<WorkspaceRegistry>,
    pub workspace_scripts: Arc<WorkspaceScriptManager>,
    pub terminals: Arc<TerminalService>,
    pub provider_snapshots: Arc<ProviderSnapshotManager>,
    pub connected_hosts: Arc<ConnectedHostsService>,
    pub forge_registry: Arc<ForgeRegistry>,
    pub access: Arc<AccessService>,
}

/// Builds the live [`LyrelToolCatalog`] wired to daemon runtime services across all
/// canonical Paseo orchestration, schedule, workspace, script, terminal, provider, and
/// browser tools.
pub fn build_live_tool_catalog(deps: LiveToolCatalogDeps) -> LyrelToolCatalog {
    let runtime = Arc::new(LiveCatalogRuntime::new(deps));
    let rt_internal_sync = Arc::clone(&runtime);
    let rt_internal_async = Arc::clone(&runtime);
    let rt_external_sync = Arc::clone(&runtime);
    let rt_external_async = Arc::clone(&runtime);
    let schedules = Arc::clone(&runtime.schedules);
    let rt_cleanup_slot = Arc::clone(&runtime.pre_archive_cleanup);

    let catalog = LyrelToolCatalog::default_catalog()
        .with_executor(Arc::new(move |binding, tool_name, arguments| {
            rt_internal_sync.execute_sync(Some(&binding.agent_id), None, tool_name, arguments)
        }))
        .with_async_executor(Arc::new(move |binding, tool_name, arguments| {
            let rt = Arc::clone(&rt_internal_async);
            Box::pin(async move {
                rt.execute_async(Some(&binding.agent_id), None, None, &tool_name, arguments)
                    .await
            })
        }))
        .with_external_executor(Arc::new(move |_caller, server_id, tool_name, arguments| {
            rt_external_sync.execute_sync(None, server_id, tool_name, arguments)
        }))
        .with_async_external_executor(Arc::new(move |caller, server_id, tool_name, arguments| {
            let rt = Arc::clone(&rt_external_async);
            Box::pin(async move {
                rt.execute_async(
                    None,
                    Some(&caller),
                    server_id.as_deref(),
                    &tool_name,
                    arguments,
                )
                .await
            })
        }));
    let _ = catalog.runtime_pre_archive_cleanup.set(rt_cleanup_slot);
    catalog.set_schedule_executor(Arc::new(move |tool_name, args| {
        execute_schedule_tool(&schedules, tool_name, args)
    }));
    catalog
}

impl LyrelToolCatalog {
    /// Builds a catalog with explicit tool definitions and an execution callback.
    pub fn new(tools: Vec<ToolDefinition>, executor: ToolExecutor) -> Self {
        Self {
            tools,
            executor,
            async_executor: None,
            external_executor: None,
            async_external_executor: None,
            live_executor: Arc::new(OnceLock::new()),
            live_async_executor: Arc::new(OnceLock::new()),
            live_external_executor: Arc::new(OnceLock::new()),
            live_async_external_executor: Arc::new(OnceLock::new()),
            schedule_executor: Arc::new(OnceLock::new()),
            pre_archive_cleanup: Arc::new(OnceLock::new()),
            runtime_pre_archive_cleanup: Arc::new(OnceLock::new()),
        }
    }

    /// Installs a pre-archive cleanup hook invoked before MCP `archive_workspace`.
    pub fn set_pre_archive_cleanup(&self, hook: PreArchiveCleanupFn) {
        let _ = self.pre_archive_cleanup.set(Arc::clone(&hook));
        if let Some(rt_slot) = self.runtime_pre_archive_cleanup.get() {
            let _ = rt_slot.set(hook);
        }
    }

    /// Installs live executors from a catalog built by [`build_live_tool_catalog`] so
    /// pre-wired `Arc<LyrelToolCatalog>` handles (e.g. providers and MCP endpoints) share
    /// the exact same live runtime executors.
    pub fn apply_live(&self, live: &Self) {
        let _ = self.live_executor.set(Arc::clone(&live.executor));
        if let Some(ref async_exec) = live.async_executor {
            let _ = self.live_async_executor.set(Arc::clone(async_exec));
        }
        if let Some(ref ext_exec) = live.external_executor {
            let _ = self.live_external_executor.set(Arc::clone(ext_exec));
        }
        if let Some(ref async_ext_exec) = live.async_external_executor {
            let _ = self
                .live_async_external_executor
                .set(Arc::clone(async_ext_exec));
        }
        if let Some(sched_exec) = live.schedule_executor.get() {
            let _ = self.schedule_executor.set(Arc::clone(sched_exec));
        }
        if let Some(rt_slot) = live.runtime_pre_archive_cleanup.get() {
            let _ = self.runtime_pre_archive_cleanup.set(Arc::clone(rt_slot));
            if let Some(existing_hook) = self.pre_archive_cleanup.get() {
                let _ = rt_slot.set(Arc::clone(existing_hook));
            }
        }
        if let Some(live_hook) = live.pre_archive_cleanup.get() {
            self.set_pre_archive_cleanup(Arc::clone(live_hook));
        }
    }

    /// Attaches a live schedule tool executor backing `ToolGroup::Schedules` across all
    /// providers holding a handle to this catalog.
    pub fn set_schedule_executor(&self, executor: ScheduleToolExecutor) {
        let _ = self.schedule_executor.set(executor);
    }

    /// Installs an async execution handler (used by `/_internal/mcp/agents` for browser reverse RPCs).
    ///
    /// Returning `None` from the handler would not apply here; wrap fallback sync tools or route
    /// only async groups inside the handler.
    pub fn with_async_executor(mut self, executor: AsyncToolExecutor) -> Self {
        self.async_executor = Some(executor);
        self
    }

    /// Overrides the external `/mcp` tool execution handler while preserving definitions.
    pub fn with_external_executor(mut self, executor: ExternalToolExecutor) -> Self {
        self.external_executor = Some(executor);
        self
    }

    /// Installs an async external `/mcp` execution handler while preserving definitions.
    pub fn with_async_external_executor(mut self, executor: AsyncExternalToolExecutor) -> Self {
        self.async_external_executor = Some(executor);
        self
    }

    /// Builds the default Lyrel tool catalog covering all 5 canonical groups:
    /// `voice`, `browser`, `orchestration`, `schedules`, and `changeRequests`.
    pub fn default_catalog() -> Self {
        let executor: ToolExecutor = Arc::new(|binding, tool_name, arguments| {
            Ok(json!({
                "ok": true,
                "tool": tool_name,
                "agentId": binding.agent_id,
                "arguments": arguments,
            }))
        });
        Self::new(default_tool_definitions(), executor)
    }

    /// Overrides the execution handler while preserving the catalog definitions.
    pub fn with_executor(mut self, executor: ToolExecutor) -> Self {
        self.executor = executor;
        self
    }

    /// Returns all tool definitions unfiltered.
    pub fn all(&self) -> &[ToolDefinition] {
        &self.tools
    }

    /// Returns tool definitions filtered by `paseoTools`, `internal`, and optional group list.
    pub fn list_filtered(&self, filter: &ToolFilter) -> Vec<ToolDefinition> {
        if !filter.paseo_tools {
            return Vec::new();
        }
        self.tools
            .iter()
            .filter(|t| {
                if t.internal_only && !filter.internal {
                    return false;
                }
                if let Some(ref allowed) = filter.allowed_groups
                    && !allowed.contains(&t.group)
                {
                    return false;
                }
                true
            })
            .cloned()
            .collect()
    }

    /// Looks up a single tool if it is visible under `filter`.
    pub fn get_filtered(&self, name: &str, filter: &ToolFilter) -> Option<ToolDefinition> {
        if !filter.paseo_tools {
            return None;
        }
        self.tools
            .iter()
            .find(|t| {
                if t.name != name {
                    return false;
                }
                if t.internal_only && !filter.internal {
                    return false;
                }
                if let Some(ref allowed) = filter.allowed_groups
                    && !allowed.contains(&t.group)
                {
                    return false;
                }
                true
            })
            .cloned()
    }

    /// Returns external `/mcp` tool definitions filtered strictly by the caller's explicit
    /// `DaemonPermission` set, independent of `daemon.tools`, and hard-excluding all agent-only
    /// tools (`speak`, all `browser_*`, heartbeats, agent subscriptions, change-request watches).
    pub fn list_external(&self, permissions: &[DaemonPermission]) -> Vec<ToolDefinition> {
        let granted: HashSet<DaemonPermission> = permissions.iter().copied().collect();
        self.tools
            .iter()
            .filter(|t| {
                let Some(required) = external_tool_required_permission(t) else {
                    return false;
                };
                granted.contains(&required)
            })
            .cloned()
            .collect()
    }

    /// Looks up a single tool visible to an external `/mcp` caller with `permissions`.
    pub fn get_external(
        &self,
        name: &str,
        permissions: &[DaemonPermission],
    ) -> Option<ToolDefinition> {
        let granted: HashSet<DaemonPermission> = permissions.iter().copied().collect();
        self.tools
            .iter()
            .find(|t| {
                if t.name != name {
                    return false;
                }
                let Some(required) = external_tool_required_permission(t) else {
                    return false;
                };
                granted.contains(&required)
            })
            .cloned()
    }

    /// Invokes a tool on behalf of an external `/mcp` caller, enforcing hard exclusions and
    /// explicit permission grants without consulting `daemon.tools` or owner permissions.
    pub fn invoke_external(
        &self,
        caller: &ExternalMcpCaller,
        target_server_id: Option<&str>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, ToolCallError> {
        let tool = self
            .get_external(tool_name, &caller.permissions)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        if tool.group == ToolGroup::Schedules
            && tool.name.starts_with("schedules_")
            && target_server_id.is_none()
            && let Some(sched_exec) = self.schedule_executor.get()
        {
            return sched_exec(tool_name, arguments).map_err(ToolCallError::ExecutionFailed);
        }
        if let Some(ext_exec) = self
            .live_external_executor
            .get()
            .or(self.external_executor.as_ref())
        {
            return ext_exec(caller, target_server_id, tool_name, arguments)
                .map_err(ToolCallError::ExecutionFailed);
        }
        Ok(json!({
            "ok": true,
            "tool": tool_name,
            "serverId": target_server_id,
            "credentialId": caller.credential_id,
            "forwardedPermissions": caller.permissions,
            "arguments": arguments,
        }))
    }

    /// Async counterpart to [`Self::invoke_external`] used by HTTP `/mcp` so async daemon
    /// operations execute natively without blocking Tokio worker threads.
    pub async fn invoke_external_async(
        &self,
        caller: &ExternalMcpCaller,
        target_server_id: Option<&str>,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, ToolCallError> {
        let tool = self
            .get_external(tool_name, &caller.permissions)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        if tool.group == ToolGroup::Schedules
            && tool.name.starts_with("schedules_")
            && tool.name != "schedules_run_once"
            && target_server_id.is_none()
            && let Some(sched_exec) = self.schedule_executor.get()
        {
            return sched_exec(tool_name, arguments).map_err(ToolCallError::ExecutionFailed);
        }
        if let Some(async_ext) = self
            .live_async_external_executor
            .get()
            .or(self.async_external_executor.as_ref())
        {
            return async_ext(
                caller.clone(),
                target_server_id.map(ToOwned::to_owned),
                tool_name.to_owned(),
                arguments,
            )
            .await;
        }
        self.invoke_external(caller, target_server_id, tool_name, arguments)
    }

    /// Invokes a tool bound to `binding`, enforcing visibility and centralized [`ToolPolicy`].
    pub fn invoke(
        &self,
        binding: &AgentMcpBinding,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, ToolCallError> {
        let tool = self
            .get_filtered(tool_name, &binding.filter)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        let decision = binding
            .tool_policy
            .evaluate(tool_name)
            .map_err(|err| ToolCallError::PolicyInvalid(err.to_string()))?;
        match decision {
            ToolPolicyDecision::Allow => {
                if tool.group == ToolGroup::Schedules
                    && tool.name.starts_with("schedules_")
                    && let Some(sched_exec) = self.schedule_executor.get()
                {
                    return sched_exec(tool_name, arguments)
                        .map_err(ToolCallError::ExecutionFailed);
                }
                if let Some(exec) = self.live_executor.get() {
                    return exec(binding, tool_name, arguments)
                        .map_err(ToolCallError::ExecutionFailed);
                }
                (self.executor)(binding, tool_name, arguments)
                    .map_err(ToolCallError::ExecutionFailed)
            }
            ToolPolicyDecision::Ask => Err(ToolCallError::ApprovalRequired {
                tool: tool_name.to_owned(),
            }),
            ToolPolicyDecision::Deny { message } => Err(ToolCallError::Denied { message }),
        }
    }

    /// Async counterpart to [`Self::invoke`], delegating to `async_executor` when installed.
    pub async fn invoke_async(
        &self,
        binding: &AgentMcpBinding,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, ToolCallError> {
        let tool = self
            .get_filtered(tool_name, &binding.filter)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        let decision = binding
            .tool_policy
            .evaluate(tool_name)
            .map_err(|err| ToolCallError::PolicyInvalid(err.to_string()))?;
        match decision {
            ToolPolicyDecision::Allow => {
                if tool.group == ToolGroup::Browser
                    && let Some(async_exec) = self
                        .live_async_executor
                        .get()
                        .or(self.async_executor.as_ref())
                {
                    return async_exec(binding.clone(), tool_name.to_owned(), arguments).await;
                }
                if tool.group == ToolGroup::Schedules
                    && tool.name.starts_with("schedules_")
                    && tool.name != "schedules_run_once"
                    && let Some(sched_exec) = self.schedule_executor.get()
                {
                    return sched_exec(tool_name, arguments)
                        .map_err(ToolCallError::ExecutionFailed);
                }
                if let Some(async_exec) = self.live_async_executor.get() {
                    return async_exec(binding.clone(), tool_name.to_owned(), arguments).await;
                }
                if let Some(exec) = self.live_executor.get() {
                    return exec(binding, tool_name, arguments)
                        .map_err(ToolCallError::ExecutionFailed);
                }
                (self.executor)(binding, tool_name, arguments)
                    .map_err(ToolCallError::ExecutionFailed)
            }
            ToolPolicyDecision::Ask => Err(ToolCallError::ApprovalRequired {
                tool: tool_name.to_owned(),
            }),
            ToolPolicyDecision::Deny { message } => Err(ToolCallError::Denied { message }),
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

/// Errors returned when invoking a tool through [`LyrelToolCatalog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolCallError {
    NotFound(String),
    PolicyInvalid(String),
    ApprovalRequired { tool: String },
    Denied { message: String },
    ExecutionFailed(String),
    ExecutionFailedWithCode { code: &'static str, message: String },
}

impl ToolCallError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "tool_not_found",
            Self::PolicyInvalid(_) => "invalid_tool_policy",
            Self::ApprovalRequired { .. } => "permission_required",
            Self::Denied { .. } => "tool_denied",
            Self::ExecutionFailed(_) => "tool_execution_failed",
            Self::ExecutionFailedWithCode { code, .. } => code,
        }
    }

    pub fn message(&self) -> String {
        match self {
            Self::NotFound(name) => format!("Tool '{name}' is not available for this agent"),
            Self::PolicyInvalid(msg) => msg.clone(),
            Self::ApprovalRequired { tool } => {
                format!("Tool '{tool}' requires explicit user approval")
            }
            Self::Denied { message } => message.clone(),
            Self::ExecutionFailed(msg) => msg.clone(),
            Self::ExecutionFailedWithCode { message, .. } => message.clone(),
        }
    }
}

/// Security binding associated with one per-agent MCP bearer token.
#[derive(Debug, Clone)]
pub struct AgentMcpBinding {
    pub agent_id: String,
    pub filter: ToolFilter,
    pub tool_policy: ToolPolicy,
}

#[derive(Clone)]
struct StoredTokenEntry {
    token_hash: [u8; 32],
    binding: AgentMcpBinding,
}

/// Issues and validates cryptographically random per-agent bearer tokens for `/_internal/mcp/agents`.
///
/// Providers declaring `supports_native_paseo_tools() == true` MUST skip token issuance.
pub struct ToolCatalogTokenRegistry {
    by_agent: Mutex<HashMap<String, StoredTokenEntry>>,
    staged_by_agent: Mutex<HashMap<String, StoredTokenEntry>>,
}

impl Default for ToolCatalogTokenRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolCatalogTokenRegistry {
    pub fn new() -> Self {
        Self {
            by_agent: Mutex::new(HashMap::new()),
            staged_by_agent: Mutex::new(HashMap::new()),
        }
    }

    fn build_token_entry(
        agent_id: &str,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
        endpoint_url: &str,
    ) -> Option<(StoredTokenEntry, McpSessionEndpoint)> {
        let mut raw = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut raw) {
            eprintln!("[tool_catalog] OS CSPRNG failed while issuing MCP token: {err}");
            return None;
        }
        let token = format!("lyrel_mcp_{}", URL_SAFE_NO_PAD.encode(raw));
        let token_hash = hash_token(&token);
        let binding = AgentMcpBinding {
            agent_id: agent_id.to_owned(),
            filter,
            tool_policy,
        };
        Some((
            StoredTokenEntry {
                token_hash,
                binding,
            },
            McpSessionEndpoint {
                url: endpoint_url.to_owned(),
                token,
            },
        ))
    }

    /// Issues a per-agent MCP endpoint & bearer token ONLY when the provider does not support
    /// native Lyrel tools and `filter.paseo_tools` is enabled.
    pub fn issue_for_agent(
        &self,
        agent_id: &str,
        supports_native_paseo_tools: bool,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
        endpoint_url: &str,
    ) -> Option<McpSessionEndpoint> {
        if supports_native_paseo_tools || !filter.paseo_tools {
            self.revoke_agent(agent_id);
            return None;
        }
        let Some((entry, endpoint)) =
            Self::build_token_entry(agent_id, filter, tool_policy, endpoint_url)
        else {
            self.revoke_agent(agent_id);
            return None;
        };
        let mut guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(agent_id.to_owned(), entry);
        Some(endpoint)
    }

    /// Stages a candidate MCP token for `agent_id` WITHOUT overwriting or revoking the
    /// currently active token in `by_agent`, so a failed provider switch leaves the
    /// surviving session's token intact.
    pub fn issue_staged_for_agent(
        &self,
        agent_id: &str,
        supports_native_paseo_tools: bool,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
        endpoint_url: &str,
    ) -> Option<McpSessionEndpoint> {
        if supports_native_paseo_tools || !filter.paseo_tools {
            self.discard_staged_agent(agent_id);
            return None;
        }
        let Some((entry, endpoint)) =
            Self::build_token_entry(agent_id, filter, tool_policy, endpoint_url)
        else {
            self.discard_staged_agent(agent_id);
            return None;
        };
        let mut guard = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(agent_id.to_owned(), entry);
        Some(endpoint)
    }

    /// Promotes a previously staged token for `agent_id` to become the active binding.
    pub fn commit_staged_agent(&self, agent_id: &str) {
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        if let Some(entry) = staged {
            self.by_agent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(agent_id.to_owned(), entry);
        }
    }

    /// Discards any unpromoted staged token for `agent_id` without altering `by_agent`.
    pub fn discard_staged_agent(&self, agent_id: &str) {
        self.staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
    }

    /// Updates the stored `ToolPolicy` for an active agent token binding.
    pub fn update_policy(&self, agent_id: &str, tool_policy: ToolPolicy) {
        let mut guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(agent_id) {
            entry.binding.tool_policy = tool_policy.clone();
        }
        let mut staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = staged.get_mut(agent_id) {
            entry.binding.tool_policy = tool_policy;
        }
    }

    /// Looks up an agent binding using constant-time SHA-256 digest comparison across all tokens.
    pub fn lookup_constant_time(&self, candidate_token: &str) -> Option<AgentMcpBinding> {
        let candidate_hash = hash_token(candidate_token);
        let guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut matched: Option<AgentMcpBinding> = None;
        for entry in guard.values().chain(staged.values()) {
            let eq = constant_time_eq(&entry.token_hash, &candidate_hash);
            if eq {
                matched = Some(entry.binding.clone());
            }
        }
        matched
    }

    /// Revokes any MCP bearer token held by `agent_id`.
    pub fn revoke_agent(&self, agent_id: &str) -> bool {
        let active = self
            .by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id)
            .is_some();
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id)
            .is_some();
        active || staged
    }

    /// Returns the number of currently active per-agent MCP tokens.
    pub fn active_count(&self) -> usize {
        self.by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

/// Outcome of handling one JSON-RPC 2.0 MCP message on `/_internal/mcp/agents`.
#[derive(Debug, Clone, PartialEq)]
pub enum McpHttpReply {
    /// Standard JSON-RPC 2.0 response (`200 OK`).
    Json(Value),
    /// Notification accepted (`202 Accepted`, empty body).
    Accepted,
}

/// Processes one MCP JSON-RPC 2.0 request bound to `binding` against `catalog`.
pub fn handle_mcp_json_rpc(
    catalog: &LyrelToolCatalog,
    binding: &AgentMcpBinding,
    payload: &Value,
) -> McpHttpReply {
    let id = payload.get("id").cloned();
    let method = match payload.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return McpHttpReply::Json(jsonrpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method",
            ));
        }
    };

    match method {
        "notifications/initialized" | "notifications/cancelled" => McpHttpReply::Accepted,
        "initialize" => {
            let resp_id = id.unwrap_or(Value::Null);
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "lyrel-agent-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }
            }))
        }
        "ping" => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = catalog
                .list_filtered(&binding.filter)
                .into_iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": {
                            "lyrelGroup": t.group.as_str(),
                            "loadMode": t.load_mode,
                        }
                    })
                })
                .collect();
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let resp_id = id.unwrap_or(Value::Null);
            let params = payload.get("params").and_then(Value::as_object);
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    "Invalid params: 'name' is required",
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            match catalog.invoke(binding, name, args) {
                Ok(data) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": build_mcp_call_result(name, data)
                })),
                Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    &format!("Unknown tool: {msg}"),
                )),
                Err(err) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.message() }],
                        "isError": true,
                        "errorCode": err.code(),
                    }
                })),
            }
        }
        other => McpHttpReply::Json(jsonrpc_error(
            id.unwrap_or(Value::Null),
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

/// Async counterpart to [`handle_mcp_json_rpc`] used by `/_internal/mcp/agents` so browser
/// automation reverse RPCs execute without blocking the HTTP handler.
pub async fn handle_mcp_json_rpc_async(
    catalog: &LyrelToolCatalog,
    binding: &AgentMcpBinding,
    payload: &Value,
) -> McpHttpReply {
    let method = payload.get("method").and_then(Value::as_str);
    if method != Some("tools/call") {
        return handle_mcp_json_rpc(catalog, binding, payload);
    }
    let resp_id = payload.get("id").cloned().unwrap_or(Value::Null);
    let params = payload.get("params").and_then(Value::as_object);
    let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
        return McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            "Invalid params: 'name' is required",
        ));
    };
    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    match catalog.invoke_async(binding, name, args).await {
        Ok(data) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": build_mcp_call_result(name, data)
        })),
        Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            &format!("Unknown tool: {msg}"),
        )),
        Err(err) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {
                "content": [{ "type": "text", "text": err.message() }],
                "isError": true,
                "errorCode": err.code(),
            }
        })),
    }
}

fn build_mcp_call_result(tool_name: &str, mut data: Value) -> Value {
    if tool_name == "browser_screenshot"
        && let Some(obj) = data.as_object_mut()
    {
        let raw_b64 = obj.remove("dataBase64").and_then(|v| match v {
            Value::String(s) if !s.is_empty() => Some(s),
            _ => None,
        });
        let mime_type = obj
            .get("mimeType")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("image/png")
            .to_owned();
        let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
        if let Some(b64) = raw_b64 {
            return json!({
                "content": [
                    { "type": "text", "text": text },
                    { "type": "image", "data": b64, "mimeType": mime_type }
                ],
                "structuredContent": data,
                "isError": false
            });
        }
        return json!({
            "content": [{ "type": "text", "text": text }],
            "structuredContent": data,
            "isError": false
        });
    }
    let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": data,
        "isError": false
    })
}

/// Processes one external `/mcp` JSON-RPC 2.0 request projected strictly from `caller.permissions`.
///
/// Never consults `daemon.tools` and never escalates permissions to daemon owner rights.
pub fn handle_external_mcp_json_rpc(
    catalog: &LyrelToolCatalog,
    caller: &ExternalMcpCaller,
    payload: &Value,
) -> McpHttpReply {
    let id = payload.get("id").cloned();
    let method = match payload.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return McpHttpReply::Json(jsonrpc_error(
                id.unwrap_or(Value::Null),
                -32600,
                "Invalid Request: missing method",
            ));
        }
    };

    match method {
        "notifications/initialized" | "notifications/cancelled" => McpHttpReply::Accepted,
        "initialize" => {
            let resp_id = id.unwrap_or(Value::Null);
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {
                        "tools": { "listChanged": false }
                    },
                    "serverInfo": {
                        "name": "lyrel-mcp",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }
            }))
        }
        "ping" => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": id.unwrap_or(Value::Null),
            "result": {}
        })),
        "tools/list" => {
            let tools: Vec<Value> = catalog
                .list_external(&caller.permissions)
                .into_iter()
                .map(|t| {
                    let required = external_tool_required_permission(&t);
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": t.input_schema,
                        "annotations": {
                            "lyrelGroup": t.group.as_str(),
                            "requiredPermission": required,
                        }
                    })
                })
                .collect();
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": id.unwrap_or(Value::Null),
                "result": { "tools": tools }
            }))
        }
        "tools/call" => {
            let resp_id = id.unwrap_or(Value::Null);
            let params = payload.get("params").and_then(Value::as_object);
            let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    "Invalid params: 'name' is required",
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            let target_server_id = args
                .get("serverId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            match catalog.invoke_external(caller, target_server_id.as_deref(), name, args) {
                Ok(data) => {
                    let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
                    McpHttpReply::Json(json!({
                        "jsonrpc": "2.0",
                        "id": resp_id,
                        "result": {
                            "content": [{ "type": "text", "text": text }],
                            "structuredContent": data,
                            "isError": false
                        }
                    }))
                }
                Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
                    resp_id,
                    -32602,
                    &format!("Unknown tool: {msg}"),
                )),
                Err(err) => McpHttpReply::Json(json!({
                    "jsonrpc": "2.0",
                    "id": resp_id,
                    "result": {
                        "content": [{ "type": "text", "text": err.message() }],
                        "isError": true,
                        "errorCode": err.code(),
                    }
                })),
            }
        }
        other => McpHttpReply::Json(jsonrpc_error(
            id.unwrap_or(Value::Null),
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

/// Async counterpart to [`handle_external_mcp_json_rpc`] used by HTTP `/mcp` so async
/// daemon tools execute without blocking Tokio worker threads.
pub async fn handle_external_mcp_json_rpc_async(
    catalog: &LyrelToolCatalog,
    caller: &ExternalMcpCaller,
    payload: &Value,
) -> McpHttpReply {
    let method = payload.get("method").and_then(Value::as_str);
    if method != Some("tools/call") {
        return handle_external_mcp_json_rpc(catalog, caller, payload);
    }
    let resp_id = payload.get("id").cloned().unwrap_or(Value::Null);
    let params = payload.get("params").and_then(Value::as_object);
    let Some(name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
        return McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            "Invalid params: 'name' is required",
        ));
    };
    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let target_server_id = args
        .get("serverId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    match catalog
        .invoke_external_async(caller, target_server_id.as_deref(), name, args)
        .await
    {
        Ok(data) => {
            let text = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_owned());
            McpHttpReply::Json(json!({
                "jsonrpc": "2.0",
                "id": resp_id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": data,
                    "isError": false
                }
            }))
        }
        Err(ToolCallError::NotFound(msg)) => McpHttpReply::Json(jsonrpc_error(
            resp_id,
            -32602,
            &format!("Unknown tool: {msg}"),
        )),
        Err(err) => McpHttpReply::Json(json!({
            "jsonrpc": "2.0",
            "id": resp_id,
            "result": {
                "content": [{ "type": "text", "text": err.message() }],
                "isError": true,
                "errorCode": err.code(),
            }
        })),
    }
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn tool_def(
    name: &str,
    group: ToolGroup,
    description: &str,
    input_schema: Value,
    internal_only: bool,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        group,
        description: description.to_owned(),
        input_schema,
        internal_only,
        required_permission: None,
        load_mode: "essential".to_owned(),
    }
}

fn ext_tool_def(
    name: &str,
    group: ToolGroup,
    permission: DaemonPermission,
    description: &str,
    input_schema: Value,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_owned(),
        group,
        description: description.to_owned(),
        input_schema,
        internal_only: false,
        required_permission: Some(permission),
        load_mode: "essential".to_owned(),
    }
}

fn agent_id_schema_prop() -> Value {
    json!({
        "type": "string",
        "description": "Full agent ID or unique ID prefix (for example, from list_agents or lyrel ls)."
    })
}

fn server_id_schema_prop() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": "Destination server ID from list_hosts; omit for this host."
    })
}

fn default_tool_definitions() -> Vec<ToolDefinition> {
    let mut defs = vec![
        // Voice group (internal `speak` for hidden voice background agents; hard-excluded from external /mcp)
        tool_def(
            "speak",
            ToolGroup::Voice,
            "Speak text to the user via daemon-managed voice output. Blocks until playback completes.",
            json!({
                "type": "object",
                "properties": { "text": { "type": "string", "minLength": 1, "maxLength": 4000 } },
                "required": ["text"]
            }),
            true,
        ),
        tool_def(
            "voice_speak",
            ToolGroup::Voice,
            "Synthesize a short spoken status update for the active workspace.",
            json!({
                "type": "object",
                "properties": { "text": { "type": "string" } },
                "required": ["text"]
            }),
            false,
        ),
        tool_def(
            "voice_stop",
            ToolGroup::Voice,
            "Stop any currently playing voice utterance.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
    ];
    // Browser group (all 23 internal Agent browser tools)
    defs.extend(crate::browser_tools::browser_tool_definitions());
    defs.extend(vec![
        // Canonical Paseo Orchestration tools (34)
        ext_tool_def(
            "list_hosts",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "Discover this host and registered destination hosts for fleet tools.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "create_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Create a workspace using an existing local checkout, a new managed worktree, or a standalone managed directory.",
            json!({
                "type": "object",
                "properties": {
                    "isolation": { "type": "string", "enum": ["local", "worktree", "managed"] },
                    "path": { "type": "string" },
                    "projectId": { "type": "string" },
                    "title": { "type": "string", "minLength": 1 },
                    "background": { "type": "boolean" },
                    "mode": { "type": "string", "enum": ["branch-off", "checkout-branch", "checkout-pr"] },
                    "worktreeSlug": { "type": "string", "minLength": 1 },
                    "branchName": { "type": "string", "minLength": 1 },
                    "baseBranch": { "type": "string", "minLength": 1 },
                    "branch": { "type": "string", "minLength": 1 },
                    "prNumber": { "type": "integer", "minimum": 1 },
                    "forge": { "type": "string", "minLength": 1 },
                    "metadata": { "type": "object" },
                    "serverId": server_id_schema_prop()
                },
                "required": ["isolation"]
            }),
        ),
        ext_tool_def(
            "list_workspaces",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List active workspaces as compact summaries. Supports search query, projectId, and cwd filtering, bounded by limit (default 20, max 100).",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "projectId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "includeBackground": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "inspect_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Inspect a single active workspace in full detail, including metadata, branches, labels, status, and timestamps.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "archive_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Archive a workspace.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "force": { "type": "boolean" }
                },
                "required": ["workspaceId"]
            }),
        ),
        ext_tool_def(
            "rename_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Rename a workspace by setting its user-visible title.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "title": { "type": "string", "minLength": 1 }
                },
                "required": ["title"]
            }),
        ),
        ext_tool_def(
            "update_workspace",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceManage,
            "Update a workspace's title and/or structured metadata.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "title": { "type": ["string", "null"] },
                    "metadata": { "type": "object" },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "create_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Create an agent session with a <provider>/<model> pair and an initial prompt.",
            json!({
                "type": "object",
                "properties": {
                    "title": { "type": "string", "minLength": 1, "maxLength": 60 },
                    "provider": { "type": "string", "minLength": 1 },
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "settings": {
                        "type": "object",
                        "properties": {
                            "modeId": { "type": "string" },
                            "thinkingOptionId": { "type": "string" },
                            "features": { "type": "object" },
                            "systemPrompt": { "type": "string" }
                        }
                    },
                    "initialPrompt": { "type": "string", "minLength": 1 },
                    "background": { "type": "boolean" },
                    "detached": { "type": "boolean" },
                    "subscribe": { "type": "boolean", "default": false },
                    "serverId": server_id_schema_prop()
                },
                "required": ["title", "provider", "initialPrompt"]
            }),
        ),
        ext_tool_def(
            "send_agent_prompt",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Send a prompt to an agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "prompt": { "type": "string" },
                    "sessionMode": { "type": "string" },
                    "activeTurnBehavior": { "type": "string", "enum": ["steer", "queue", "interrupt"] },
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId", "prompt"]
            }),
        ),
        tool_def(
            "subscribe_agent",
            ToolGroup::Orchestration,
            "Create or keep a durable subscription to another agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
            true,
        ),
        tool_def(
            "unsubscribe_agent",
            ToolGroup::Orchestration,
            "Remove your durable subscription to another agent.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
            true,
        ),
        tool_def(
            "list_agent_subscriptions",
            ToolGroup::Orchestration,
            "List all active durable agent subscriptions owned by this agent.",
            json!({ "type": "object", "properties": {} }),
            true,
        ),
        ext_tool_def(
            "get_agent_status",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return the latest snapshot for an agent, including lifecycle state, capabilities, and pending permissions.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "get_agent_activity",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return recent agent timeline entries as a curated summary.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "limit": { "type": "number" },
                    "serverId": server_id_schema_prop()
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "list_agents",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List recent agents as compact summaries across the host.",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "workspaceId": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string", "minLength": 1 },
                    "statuses": { "type": "array", "items": { "type": "string", "enum": ["initializing", "idle", "running", "error", "closed"] } },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "includeArchived": { "type": "boolean", "default": false },
                    "includeBackground": { "type": "boolean", "default": false },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "serverId": server_id_schema_prop()
                }
            }),
        ),
        ext_tool_def(
            "cancel_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Abort the agent's current run but keep the agent alive for future tasks.",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "archive_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Archive an agent (soft-delete).",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "kill_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Terminate an agent session permanently.",
            json!({
                "type": "object",
                "properties": { "agentId": agent_id_schema_prop() },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "update_agent",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Update an agent name, labels, and/or runtime settings.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "name": { "type": "string" },
                    "labels": { "type": "object", "additionalProperties": { "type": "string" } },
                    "settings": {
                        "type": "object",
                        "properties": {
                            "modeId": { "type": "string" },
                            "model": { "type": ["string", "null"] },
                            "thinkingOptionId": { "type": ["string", "null"] },
                            "features": { "type": "object" }
                        }
                    }
                },
                "required": ["agentId"]
            }),
        ),
        ext_tool_def(
            "set_agent_mode",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Switch the agent's session mode.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "modeId": { "type": "string" }
                },
                "required": ["agentId", "modeId"]
            }),
        ),
        ext_tool_def(
            "list_pending_permissions",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Return all pending permission requests across all agents.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "respond_to_permission",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Approve or deny a pending permission request.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": agent_id_schema_prop(),
                    "requestId": { "type": "string" },
                    "response": { "type": "object" }
                },
                "required": ["agentId", "requestId", "response"]
            }),
        ),
        ext_tool_def(
            "list_providers",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List configured agent providers, availability, and their modes.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "list_models",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List models for an agent provider.",
            json!({
                "type": "object",
                "properties": { "provider": { "type": "string" } },
                "required": ["provider"]
            }),
        ),
        ext_tool_def(
            "list_profiles",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "List configured agent profiles.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "inspect_provider",
            ToolGroup::Orchestration,
            DaemonPermission::DaemonRead,
            "Inspect compact provider capabilities for orchestration.",
            json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "settings": { "type": "object" }
                },
                "required": ["provider"]
            }),
        ),
        ext_tool_def(
            "list_workspace_scripts",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List configured workspace scripts and their lifecycle, service port, active tunnel, health, and terminal ID.",
            json!({
                "type": "object",
                "properties": { "workspaceId": { "type": "string" } },
                "required": ["workspaceId"]
            }),
        ),
        ext_tool_def(
            "start_workspace_script",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Start one configured workspace script.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string" },
                    "scriptName": { "type": "string", "minLength": 1 }
                },
                "required": ["workspaceId", "scriptName"]
            }),
        ),
        ext_tool_def(
            "stop_workspace_script",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Stop a running workspace script.",
            json!({
                "type": "object",
                "properties": {
                    "workspaceId": { "type": "string" },
                    "scriptName": { "type": "string", "minLength": 1 }
                },
                "required": ["workspaceId", "scriptName"]
            }),
        ),
        ext_tool_def(
            "list_terminals",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "List terminals for a working directory or across all working directories.",
            json!({
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "all": { "type": "boolean" }
                }
            }),
        ),
        ext_tool_def(
            "create_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Create a terminal session for a working directory.",
            json!({
                "type": "object",
                "properties": {
                    "cwd": { "type": "string" },
                    "name": { "type": "string" }
                }
            }),
        ),
        ext_tool_def(
            "kill_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Kill an existing terminal session.",
            json!({
                "type": "object",
                "properties": { "terminalId": { "type": "string" } },
                "required": ["terminalId"]
            }),
        ),
        ext_tool_def(
            "capture_terminal",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceRead,
            "Capture plain-text terminal output lines from a terminal session.",
            json!({
                "type": "object",
                "properties": {
                    "terminalId": { "type": "string" },
                    "start": { "type": "number" },
                    "end": { "type": "number" },
                    "scrollback": { "type": "boolean" },
                    "stripAnsi": { "type": "boolean", "default": true }
                },
                "required": ["terminalId"]
            }),
        ),
        ext_tool_def(
            "send_terminal_keys",
            ToolGroup::Orchestration,
            DaemonPermission::WorkspaceWrite,
            "Send text or key tokens to a terminal session.",
            json!({
                "type": "object",
                "properties": {
                    "terminalId": { "type": "string" },
                    "keys": { "type": "string" },
                    "literal": { "type": "boolean" }
                },
                "required": ["terminalId", "keys"]
            }),
        ),
        // Canonical Paseo Schedules tools (11)
        ext_tool_def(
            "create_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Create a recurring schedule that starts a new agent on a cron cadence.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "minLength": 1 },
                    "cron": { "type": "string", "minLength": 1 },
                    "timezone": { "type": "string", "minLength": 1 },
                    "name": { "type": "string" },
                    "provider": { "type": "string", "minLength": 1 },
                    "cwd": { "type": "string" },
                    "isolation": { "type": "string", "enum": ["local", "worktree"] },
                    "archiveOnFinish": { "type": "boolean" },
                    "maxRuns": { "type": "integer", "minimum": 1 },
                    "expiresIn": { "type": "string" }
                },
                "required": ["prompt", "cron", "provider"]
            }),
        ),
        tool_def(
            "create_heartbeat",
            ToolGroup::Schedules,
            "Create a recurring heartbeat that sends you a prompt on a cron cadence.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string", "minLength": 1 },
                    "cron": { "type": "string", "minLength": 1 },
                    "timezone": { "type": "string", "minLength": 1 },
                    "name": { "type": "string" },
                    "maxRuns": { "type": "integer", "minimum": 1 },
                    "expiresIn": { "type": "string" }
                },
                "required": ["prompt", "cron"]
            }),
            true,
        ),
        tool_def(
            "delete_heartbeat",
            ToolGroup::Schedules,
            "Delete one of your heartbeats.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string", "minLength": 1 } },
                "required": ["id"]
            }),
            true,
        ),
        ext_tool_def(
            "list_schedules",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "List all schedules managed by the daemon.",
            json!({ "type": "object", "properties": {} }),
        ),
        ext_tool_def(
            "inspect_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Inspect a schedule and its run history.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "pause_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Pause an active schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "resume_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Resume a paused schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "delete_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Delete a schedule permanently.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "update_schedule",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Update an existing schedule.",
            json!({
                "type": "object",
                "properties": {
                    "id": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "name": { "type": ["string", "null"] },
                    "prompt": { "type": "string" },
                    "maxRuns": { "type": ["integer", "null"] },
                    "provider": { "type": "string" },
                    "model": { "type": ["string", "null"] },
                    "mode": { "type": ["string", "null"] },
                    "cwd": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" },
                    "expiresIn": { "type": "string" },
                    "clearExpires": { "type": "boolean" }
                },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "schedule_logs",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Get the run history (logs) for a schedule.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string" } },
                "required": ["id"]
            }),
        ),
        ext_tool_def(
            "run_schedule_once",
            ToolGroup::Schedules,
            DaemonPermission::AutomationManage,
            "Run a schedule immediately without changing its cron cadence.",
            json!({
                "type": "object",
                "properties": { "id": { "type": "string", "minLength": 1 } },
                "required": ["id"]
            }),
        ),
        // Canonical Paseo ChangeRequests watches (internal agent-only; hard-excluded from external /mcp)
        tool_def(
            "subscribe_change_request",
            ToolGroup::ChangeRequests,
            "Watch a pull request or merge request for status updates.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "minLength": 1 } },
                "required": ["url"]
            }),
            true,
        ),
        tool_def(
            "unsubscribe_change_request",
            ToolGroup::ChangeRequests,
            "Stop watching a pull request or merge request.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string", "minLength": 1 } },
                "required": ["url"]
            }),
            true,
        ),
        // Backward-compatible legacy Lyrel tool definitions kept for existing internal/schedule tests
        tool_def(
            "orchestration_spawn_agent",
            ToolGroup::Orchestration,
            "Create a child agent session in the workspace.",
            json!({
                "type": "object",
                "properties": {
                    "provider": { "type": "string" },
                    "prompt": { "type": "string" },
                    "title": { "type": "string" }
                },
                "required": ["provider", "prompt"]
            }),
            false,
        ),
        tool_def(
            "orchestration_send_message",
            ToolGroup::Orchestration,
            "Send a message to an existing agent session.",
            json!({
                "type": "object",
                "properties": {
                    "agentId": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["agentId", "text"]
            }),
            false,
        ),
        tool_def(
            "orchestration_internal_state",
            ToolGroup::Orchestration,
            "Inspect internal daemon orchestration coordination metadata.",
            json!({ "type": "object", "properties": {} }),
            true,
        ),
        tool_def(
            "schedules_list",
            ToolGroup::Schedules,
            "List configured cron schedules for the current host.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
        tool_def(
            "schedules_inspect",
            ToolGroup::Schedules,
            "Inspect a single schedule by ID.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_logs",
            ToolGroup::Schedules,
            "Fetch run log history for a schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_create",
            ToolGroup::Schedules,
            "Create a cron schedule targeting an existing agent or spawning a new agent session.",
            json!({
                "type": "object",
                "properties": {
                    "name": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "prompt": { "type": "string" },
                    "agentId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "provider": { "type": "string" },
                    "model": { "type": "string" },
                    "modeId": { "type": "string" },
                    "maxRuns": { "type": "integer" },
                    "expiresAt": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" }
                },
                "required": ["cron", "prompt"]
            }),
            false,
        ),
        tool_def(
            "schedules_update",
            ToolGroup::Schedules,
            "Update an existing schedule.",
            json!({
                "type": "object",
                "properties": {
                    "scheduleId": { "type": "string" },
                    "name": { "type": "string" },
                    "prompt": { "type": "string" },
                    "cron": { "type": "string" },
                    "timezone": { "type": "string" },
                    "maxRuns": { "type": "integer" },
                    "expiresAt": { "type": "string" },
                    "archiveOnFinish": { "type": "boolean" }
                },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_pause",
            ToolGroup::Schedules,
            "Pause an active schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_resume",
            ToolGroup::Schedules,
            "Resume a paused schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_delete",
            ToolGroup::Schedules,
            "Delete a persisted schedule by ID.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "schedules_run_once",
            ToolGroup::Schedules,
            "Trigger a single immediate run of a schedule.",
            json!({
                "type": "object",
                "properties": { "scheduleId": { "type": "string" } },
                "required": ["scheduleId"]
            }),
            false,
        ),
        tool_def(
            "change_requests_get",
            ToolGroup::ChangeRequests,
            "Fetch metadata and review status for a forge change request (PR/MR).",
            json!({
                "type": "object",
                "properties": { "number": { "type": "integer" } },
                "required": ["number"]
            }),
            false,
        ),
        tool_def(
            "change_requests_list",
            ToolGroup::ChangeRequests,
            "List open change requests associated with the active workspace.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
    ]);
    defs
}

struct LiveCatalogRuntime {
    browser_tools: Arc<BrowserHostRegistry>,
    schedules: Arc<ScheduleService>,
    agents: Arc<AgentManager>,
    workspaces: Arc<WorkspaceRegistry>,
    workspace_scripts: Arc<WorkspaceScriptManager>,
    terminals: Arc<TerminalService>,
    provider_snapshots: Arc<ProviderSnapshotManager>,
    connected_hosts: Arc<ConnectedHostsService>,
    pre_archive_cleanup: Arc<OnceLock<PreArchiveCleanupFn>>,
    _forge_registry: Arc<ForgeRegistry>,
    _access: Arc<AccessService>,
    lyrel_home: PathBuf,
}

impl LiveCatalogRuntime {
    fn new(deps: LiveToolCatalogDeps) -> Self {
        let lyrel_home = deps
            .schedules
            .schedules_dir()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            browser_tools: deps.browser_tools,
            schedules: deps.schedules,
            agents: deps.agents,
            workspaces: deps.workspaces,
            workspace_scripts: deps.workspace_scripts,
            terminals: deps.terminals,
            provider_snapshots: deps.provider_snapshots,
            connected_hosts: deps.connected_hosts,
            pre_archive_cleanup: Arc::new(OnceLock::new()),
            _forge_registry: deps.forge_registry,
            _access: deps.access,
            lyrel_home,
        }
    }

    fn resolve_remote_server_id<'a>(
        &self,
        server_id: Option<&'a str>,
        args: &'a Value,
    ) -> Option<&'a str> {
        let sid = server_id
            .or_else(|| args.get("serverId").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        let dir = self.connected_hosts.list();
        if dir.self_info.server_id == sid {
            None
        } else {
            Some(sid)
        }
    }

    fn resolve_agent_id(&self, requested: &str) -> Result<String, String> {
        let trimmed = requested.trim();
        if trimmed.is_empty() {
            return Err("Agent ID cannot be empty".to_owned());
        }
        if let Ok(Some(exact)) = self.agents.get_agent(trimmed)
            && !exact.internal
        {
            return Ok(exact.id);
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut matches = Vec::new();
        if let Ok(active) = self.agents.list_agents(true, false) {
            for a in active {
                if a.id.to_ascii_lowercase().starts_with(&lower) {
                    matches.push(a.id);
                }
            }
        }
        if let Ok(archived) = self.agents.list_archived(500, true) {
            for a in archived {
                if !a.internal
                    && a.id.to_ascii_lowercase().starts_with(&lower)
                    && !matches.contains(&a.id)
                {
                    matches.push(a.id);
                }
            }
        }
        if matches.len() == 1 {
            return Ok(matches.remove(0));
        }
        if matches.len() > 1 {
            return Err(format!("Agent ID prefix '{trimmed}' is ambiguous"));
        }
        Err(format!("Agent {trimmed} not found"))
    }

    fn execute_sync(
        &self,
        caller_agent_id: Option<&str>,
        server_id: Option<&str>,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, String> {
        if let Some(sid) = self.resolve_remote_server_id(server_id, &args) {
            return Err(format!(
                "Remote host '{sid}' routing requires asynchronous execution"
            ));
        }
        match tool_name {
            "list_hosts" => {
                let dir = self.connected_hosts.list();
                Ok(json!({
                    "self": {
                        "serverId": dir.self_info.server_id,
                        "label": dir.self_info.label,
                    },
                    "hosts": dir.hosts,
                }))
            }
            "list_workspaces" => self.exec_list_workspaces(&args),
            "inspect_workspace" => self.exec_inspect_workspace(caller_agent_id, &args),
            "rename_workspace" => self.exec_rename_workspace(caller_agent_id, &args),
            "update_workspace" => self.exec_update_workspace(caller_agent_id, &args),
            "list_agents" => self.exec_list_agents(&args),
            "get_agent_status" => self.exec_get_agent_status(&args),
            "get_agent_activity" => self.exec_get_agent_activity(&args),
            "list_pending_permissions" => self.exec_list_pending_permissions(),
            "list_profiles" => self.exec_list_profiles(),
            "list_workspace_scripts" => {
                let ws_id = req_str(&args, "workspaceId")?;
                let scripts = self
                    .workspace_scripts
                    .list_scripts(ws_id)
                    .map_err(|e| e.to_string())?;
                Ok(json!({ "scripts": scripts }))
            }
            "send_terminal_keys" => self.exec_send_terminal_keys(&args),
            "list_schedules" => self.exec_list_schedules(),
            "inspect_schedule" => {
                let id = req_str(&args, "id")?;
                let sched = self.schedules.inspect(id).map_err(|e| e.to_string())?;
                serde_json::to_value(sched).map_err(|e| e.to_string())
            }
            "pause_schedule" => {
                let id = req_str(&args, "id")?;
                let _ = self.schedules.pause(id).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true }))
            }
            "resume_schedule" => {
                let id = req_str(&args, "id")?;
                let _ = self.schedules.resume(id).map_err(|e| e.to_string())?;
                Ok(json!({ "success": true }))
            }
            "delete_schedule" => {
                let id = req_str(&args, "id")?;
                let deleted = self.schedules.delete(id).map_err(|e| e.to_string())?;
                if !deleted {
                    return Err(format!("Schedule {id} not found"));
                }
                Ok(json!({ "success": true }))
            }
            "schedule_logs" => {
                let id = req_str(&args, "id")?;
                let runs = self.schedules.logs(id).map_err(|e| e.to_string())?;
                Ok(json!({ "runs": runs }))
            }
            "create_schedule" => self.exec_create_schedule(caller_agent_id, &args),
            "update_schedule" => self.exec_update_schedule(&args),
            "create_heartbeat" => self.exec_create_heartbeat(caller_agent_id, &args),
            "delete_heartbeat" => self.exec_delete_heartbeat(caller_agent_id, &args),
            "speak"
            | "voice_speak"
            | "voice_stop"
            | "subscribe_agent"
            | "unsubscribe_agent"
            | "list_agent_subscriptions"
            | "subscribe_change_request"
            | "unsubscribe_change_request"
            | "orchestration_internal_state" => {
                let agent_id = caller_agent_id.ok_or_else(|| {
                    format!("Tool '{tool_name}' is only available inside an agent session")
                })?;
                Ok(json!({
                    "ok": true,
                    "tool": tool_name,
                    "agentId": agent_id,
                    "arguments": args,
                }))
            }
            "change_requests_list" => Ok(json!({ "changeRequests": [] })),
            "change_requests_get" => {
                let num = args
                    .get("number")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "'number' is required".to_owned())?;
                Ok(json!({ "number": num, "status": "unknown" }))
            }
            name if name.starts_with("schedules_") => {
                execute_schedule_tool(&self.schedules, name, args)
            }
            _ => Err(format!(
                "Tool '{tool_name}' requires asynchronous execution"
            )),
        }
    }

    async fn execute_async(
        &self,
        caller_agent_id: Option<&str>,
        external_caller: Option<&ExternalMcpCaller>,
        server_id: Option<&str>,
        tool_name: &str,
        args: Value,
    ) -> Result<Value, ToolCallError> {
        if tool_name.starts_with("browser_") {
            let agent_id = caller_agent_id.ok_or_else(|| {
                ToolCallError::ExecutionFailed("browser tools require an agent session".to_owned())
            })?;
            return self
                .browser_tools
                .execute_tool(agent_id, tool_name, args)
                .await
                .map_err(|err| ToolCallError::ExecutionFailedWithCode {
                    code: err.code(),
                    message: err.to_string(),
                });
        }

        if let Some(remote_server_id) = self.resolve_remote_server_id(server_id, &args) {
            return self
                .execute_remote_tool(remote_server_id, tool_name, &args, external_caller)
                .await;
        }

        match tool_name {
            "create_workspace" => self
                .exec_create_workspace(caller_agent_id, &args)
                .map_err(ToolCallError::ExecutionFailed),
            "archive_workspace" => self
                .exec_archive_workspace(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "create_agent" | "orchestration_spawn_agent" => self
                .exec_create_agent(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "send_agent_prompt" | "orchestration_send_message" => self
                .exec_send_agent_prompt(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "cancel_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .agents
                    .interrupt_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "archive_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                self.agents
                    .archive_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "kill_agent" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                self.agents
                    .close_agent(&id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "update_agent" => self
                .exec_update_agent(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "set_agent_mode" => {
                let raw_id = req_str(&args, "agentId").map_err(ToolCallError::ExecutionFailed)?;
                let mode_id = req_str(&args, "modeId").map_err(ToolCallError::ExecutionFailed)?;
                let id = self
                    .resolve_agent_id(raw_id)
                    .map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .agents
                    .set_mode(&id, mode_id.to_owned())
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true, "newMode": mode_id }))
            }
            "respond_to_permission" => self
                .exec_respond_to_permission(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "list_providers" => self
                .exec_list_providers()
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "list_models" => self
                .exec_list_models(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "inspect_provider" => self
                .exec_inspect_provider(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "start_workspace_script" => {
                let ws_id =
                    req_str(&args, "workspaceId").map_err(ToolCallError::ExecutionFailed)?;
                let name = req_str(&args, "scriptName").map_err(ToolCallError::ExecutionFailed)?;
                let script = self
                    .workspace_scripts
                    .start_script(ws_id, name)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "script": script }))
            }
            "stop_workspace_script" => {
                let ws_id =
                    req_str(&args, "workspaceId").map_err(ToolCallError::ExecutionFailed)?;
                let name = req_str(&args, "scriptName").map_err(ToolCallError::ExecutionFailed)?;
                let script = self
                    .workspace_scripts
                    .stop_script(ws_id, name)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "script": script }))
            }
            "list_terminals" => self
                .exec_list_terminals(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "create_terminal" => self
                .exec_create_terminal(caller_agent_id, &args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "kill_terminal" => {
                let tid = req_str(&args, "terminalId").map_err(ToolCallError::ExecutionFailed)?;
                let _ = self
                    .terminals
                    .kill_terminal(tid)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "success": true }))
            }
            "capture_terminal" => self
                .exec_capture_terminal(&args)
                .await
                .map_err(ToolCallError::ExecutionFailed),
            "run_schedule_once" => {
                let id = req_str(&args, "id").map_err(ToolCallError::ExecutionFailed)?;
                let res = self
                    .schedules
                    .run_once(id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                serde_json::to_value(res.record)
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))
            }
            "schedules_run_once" => {
                let id = req_str(&args, "scheduleId").map_err(ToolCallError::ExecutionFailed)?;
                let res = self
                    .schedules
                    .run_once(id)
                    .await
                    .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;
                Ok(json!({ "schedule": res.record, "run": res.run }))
            }
            _ => self
                .execute_sync(caller_agent_id, server_id, tool_name, args)
                .map_err(ToolCallError::ExecutionFailed),
        }
    }

    fn exec_list_workspaces(&self, args: &Value) -> Result<Value, String> {
        let include_bg = args
            .get("includeBackground")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let project_id = args
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cwd_filter = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;

        let all = self
            .workspaces
            .list(include_bg, false)
            .map_err(|e| e.to_string())?;
        let filtered: Vec<_> = all
            .into_iter()
            .filter(|ws| project_id.is_none_or(|p| ws.project_id.as_deref() == Some(p)))
            .filter(|ws| {
                cwd_filter.is_none_or(|c| path_starts_with(&ws.cwd, c))
            })
            .filter(|ws| {
                query.as_deref().is_none_or(|q| {
                    ws.workspace_id.to_ascii_lowercase().contains(q)
                        || ws.display_name.to_ascii_lowercase().contains(q)
                        || ws
                            .title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(q))
                        || ws.cwd.to_ascii_lowercase().contains(q)
                        || ws
                            .branch
                            .as_deref()
                            .is_some_and(|b| b.to_ascii_lowercase().contains(q))
                })
            })
            .collect();
        let total_count = filtered.len();
        let has_more = total_count > limit;
        let items: Vec<Value> = filtered
            .into_iter()
            .take(limit)
            .map(|ws| {
                json!({
                    "workspaceId": ws.workspace_id,
                    "projectId": ws.project_id,
                    "name": ws.title.clone().unwrap_or_else(|| ws.display_name.clone()),
                    "title": ws.title,
                    "cwd": ws.cwd,
                    "kind": ws.kind,
                    "branch": ws.branch,
                    "background": ws.background,
                    "updatedAt": ws.updated_at,
                })
            })
            .collect();
        Ok(json!({
            "workspaces": items,
            "totalCount": total_count,
            "hasMore": has_more,
        }))
    }

    fn resolve_target_workspace_id(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<String, String> {
        if let Some(ws_id) = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Ok(ws_id.to_owned());
        }
        if let Some(aid) = caller_agent_id
            && let Ok(Some(agent)) = self.agents.get_agent(aid)
            && let Some(ws_id) = agent.workspace_id
        {
            return Ok(ws_id);
        }
        Err("workspaceId is required outside an agent-scoped session".to_owned())
    }

    fn exec_inspect_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let ws = self
            .workspaces
            .get(&ws_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Workspace {ws_id} not found"))?;
        serde_json::to_value(ws).map_err(|e| e.to_string())
    }

    fn exec_create_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let isolation_raw = req_str(args, "isolation")?;
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let project_id = args
            .get("projectId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let fallback_cwd = caller_agent_id
            .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
            .map(|a| a.cwd);
        let resolved_path = args
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or(fallback_cwd);

        let isolation = match isolation_raw {
            "local" => {
                let cwd = resolved_path.ok_or_else(|| "path is required for local isolation".to_owned())?;
                WorkspaceIsolation::ProjectDirectory {
                    cwd: PathBuf::from(cwd),
                }
            }
            "worktree" => {
                let repo_root =
                    resolved_path.ok_or_else(|| "path is required for worktree isolation".to_owned())?;
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("branch-off");
                let (branch_action, base_ref, branch_name) = match mode {
                    "branch-off" => (
                        BranchAction::BranchOff,
                        args.get("baseBranch")
                            .and_then(Value::as_str)
                            .unwrap_or("HEAD")
                            .to_owned(),
                        args.get("branchName")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                    ),
                    "checkout-branch" => {
                        let branch = req_str(args, "branch")?.to_owned();
                        (BranchAction::CheckOut, branch, None)
                    }
                    other => {
                        return Err(format!("Unsupported worktree mode '{other}'"));
                    }
                };
                WorkspaceIsolation::NewWorktree {
                    repo_root: PathBuf::from(repo_root),
                    base_ref,
                    branch_action,
                    branch_name,
                }
            }
            "managed" => {
                let ws_id = format!("ws_{}", uuid::Uuid::new_v4().simple());
                let dir = self.lyrel_home.join("workspaces").join(&ws_id);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let outcome = create_managed_workspace(
                    &self.lyrel_home,
                    &self.workspaces,
                    CreateWorkspaceOptions {
                        explicit_id: Some(ws_id),
                        project_id: None,
                        isolation: WorkspaceIsolation::ProjectDirectory { cwd: dir },
                        title,
                        background,
                        internal: false,
                    },
                )
                .map_err(|e| e.to_string())?;
                return Ok(json!({
                    "workspaceId": outcome.workspace.workspace_id,
                    "projectId": outcome.workspace.project_id,
                    "cwd": outcome.workspace.cwd,
                    "isolation": "managed",
                    "kind": outcome.workspace.kind,
                    "title": outcome.workspace.title,
                    "background": outcome.workspace.background,
                    "metadata": {},
                }));
            }
            other => return Err(format!("Invalid isolation '{other}'")),
        };

        let outcome = create_managed_workspace(
            &self.lyrel_home,
            &self.workspaces,
            CreateWorkspaceOptions {
                explicit_id: None,
                project_id,
                isolation,
                title,
                background,
                internal: false,
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": outcome.workspace.workspace_id,
            "projectId": outcome.workspace.project_id,
            "cwd": outcome.workspace.cwd,
            "isolation": isolation_raw,
            "kind": outcome.workspace.kind,
            "title": outcome.workspace.title,
            "background": outcome.workspace.background,
            "metadata": {},
        }))
    }

    fn exec_rename_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let title = req_str(args, "title")?.to_owned();
        let updated = self
            .workspaces
            .set_title(&ws_id, Some(title.clone()))
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "success": true,
            "workspaceId": updated.workspace_id,
            "title": title,
        }))
    }

    fn exec_update_workspace(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let ws_id = self.resolve_target_workspace_id(caller_agent_id, args)?;
        let has_title = args.get("title").is_some();
        let title_patch = match args.get("title") {
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() {
                    return Err("title cannot be empty".to_owned());
                }
                Some(Some(t.to_owned()))
            }
            Some(Value::Null) => Some(None),
            Some(_) => return Err("title must be string or null".to_owned()),
            None => None,
        };
        if !has_title && args.get("metadata").is_none() {
            return Err("Specify at least one field to update: title or metadata".to_owned());
        }
        let updated = self
            .workspaces
            .update_record(&ws_id, move |rec| {
                if let Some(t) = title_patch {
                    rec.title = t;
                }
                rec.updated_at = Utc::now().to_rfc3339();
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": updated.workspace_id,
            "projectId": updated.project_id,
            "cwd": updated.cwd,
            "kind": updated.kind,
            "title": updated.title,
            "background": updated.background,
            "metadata": {},
        }))
    }

    async fn exec_archive_workspace(&self, args: &Value) -> Result<Value, String> {
        let ws_id = req_str(args, "workspaceId")?;
        let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
        let ws_cwd = self
            .workspaces
            .get(ws_id)
            .ok()
            .flatten()
            .map(|ws| PathBuf::from(&ws.cwd));
        if let Some(cleanup_hook) = self.pre_archive_cleanup.get() {
            (cleanup_hook)(ws_id.to_owned()).await;
        } else {
            self.workspace_scripts.stop_all_for_workspace(ws_id).await;
            self.terminals
                .kill_terminals_for_workspace(ws_id, ws_cwd.as_deref())
                .await;
        }
        let outcome = archive_workspace_safe(&self.lyrel_home, &self.workspaces, ws_id, force)
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "workspaceId": outcome.workspace.workspace_id,
            "archivedAgentIds": [],
            "removedDirectory": outcome.directory_removed,
        }))
    }

    async fn execute_remote_tool(
        &self,
        server_id: &str,
        tool_name: &str,
        args: &Value,
        external_caller: Option<&ExternalMcpCaller>,
    ) -> Result<Value, ToolCallError> {
        static SYNTHETIC_MCP_SOURCE_ID: AtomicU64 = AtomicU64::new(1u64 << 62);
        let source_id = SourceId::new(SYNTHETIC_MCP_SOURCE_ID.fetch_add(1, Ordering::Relaxed));

        let mut forwarded_args = args.clone();
        if let Some(obj) = forwarded_args.as_object_mut() {
            obj.remove("serverId");
        }

        let (caller_ctx, caller_permissions) = match external_caller {
            Some(ext) => (
                AccessCallerContext {
                    account_id: ext
                        .credential_id
                        .clone()
                        .unwrap_or_else(|| "external-mcp".to_owned()),
                    account_label: "External MCP".to_owned(),
                    session_id: format!("mcp_{}", uuid::Uuid::new_v4().simple()),
                    credential_id: ext.credential_id.clone(),
                    is_hub_session: false,
                },
                ext.permissions.clone(),
            ),
            None => (
                AccessCallerContext {
                    account_id: "internal-agent-mcp".to_owned(),
                    account_label: "Internal Agent MCP".to_owned(),
                    session_id: format!("mcp_{}", uuid::Uuid::new_v4().simple()),
                    credential_id: None,
                    is_hub_session: false,
                },
                vec![
                    DaemonPermission::DaemonRead,
                    DaemonPermission::WorkspaceRead,
                    DaemonPermission::WorkspaceWrite,
                    DaemonPermission::WorkspaceManage,
                    DaemonPermission::AutomationManage,
                ],
            ),
        };

        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(WsMessage, usize)>();
        let hard_close = CancellationToken::new();
        let sender = OutboundSender::new(tx, MAX_PHYSICAL_SOCKET_BUFFERED_BYTES, hard_close);
        let scope_id = format!("mcp_{}", uuid::Uuid::new_v4().simple());

        let route_id = self
            .connected_hosts
            .open_route(
                HostsRouteOpenRequest {
                    request_id: format!("mcp_open_{}", uuid::Uuid::new_v4().simple()),
                    server_id: server_id.to_owned(),
                    scope_id,
                },
                source_id,
                &caller_ctx,
                false,
                false,
                caller_permissions.clone(),
                sender,
            )
            .await
            .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

        struct RouteCleanupGuard<'a> {
            hosts: &'a ConnectedHostsService,
            source_id: SourceId,
            route_id: String,
        }
        impl Drop for RouteCleanupGuard<'_> {
            fn drop(&mut self) {
                let _ = self.hosts.close_caller_route_request(
                    self.source_id,
                    &HostsRouteCloseRequest {
                        route_id: Some(self.route_id.clone()),
                        scope_id: None,
                    },
                );
                self.hosts.detach_caller_source(self.source_id);
            }
        }
        let _cleanup = RouteCleanupGuard {
            hosts: &self.connected_hosts,
            source_id,
            route_id: route_id.clone(),
        };

        let hello = json!({
            "type": "hello",
            "clientId": format!("mcp-route-{}", uuid::Uuid::new_v4().simple()),
            "clientType": "cli",
            "protocolVersion": WS_PROTOCOL_VERSION,
            "sessionPermissions": caller_permissions,
            "capabilities": {
                "connectedHosts": true,
                "hostMultiplexing": true,
            }
        });
        self.connected_hosts
            .forward_caller_text(
                source_id,
                &HostsRouteFrameRequest {
                    route_id: route_id.clone(),
                    data: hello.to_string(),
                    binary: false,
                },
            )
            .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

        let handshake_deadline = tokio::time::Instant::now() + Duration::from_secs(15);
        loop {
            let remaining = handshake_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ToolCallError::ExecutionFailed(format!(
                    "Timed out completing routed handshake to host '{server_id}'"
                )));
            }
            let Some((ws_msg, _)) = tokio::time::timeout(remaining, rx.recv())
                .await
                .map_err(|_| {
                    ToolCallError::ExecutionFailed(format!(
                        "Timed out completing routed handshake to host '{server_id}'"
                    ))
                })?
            else {
                return Err(ToolCallError::ExecutionFailed(format!(
                    "Routed channel to host '{server_id}' closed during handshake"
                )));
            };
            if let Some(inner) = parse_routed_channel_msg(ws_msg, &route_id)? {
                let session_msg = unwrap_session_msg(&inner);
                let msg_type = session_msg.get("type").and_then(Value::as_str);
                if msg_type == Some("status")
                    && session_msg.pointer("/payload/status").and_then(Value::as_str)
                        == Some("server_info")
                {
                    break;
                }
                if msg_type == Some("hello_response") {
                    if session_msg.get("ok").and_then(Value::as_bool) == Some(false) {
                        let msg = session_msg
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Remote host rejected routed hello");
                        return Err(ToolCallError::ExecutionFailed(msg.to_owned()));
                    }
                    break;
                }
                if matches!(msg_type, Some("error" | "rpc_error")) {
                    let msg = session_msg
                        .pointer("/payload/message")
                        .or_else(|| session_msg.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("Remote host rejected routed session");
                    return Err(ToolCallError::ExecutionFailed(msg.to_owned()));
                }
            }
        }

        let req_id = format!("mcp_req_{}", uuid::Uuid::new_v4().simple());
        let tool_req = json!({
            "type": "session",
            "message": {
                "type": "lyrel.mcp.tool_call.request",
                "payload": {
                    "requestId": req_id,
                    "name": tool_name,
                    "arguments": forwarded_args,
                }
            }
        });
        self.connected_hosts
            .forward_caller_text(
                source_id,
                &HostsRouteFrameRequest {
                    route_id: route_id.clone(),
                    data: tool_req.to_string(),
                    binary: false,
                },
            )
            .map_err(|e| ToolCallError::ExecutionFailed(e.to_string()))?;

        let call_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let remaining = call_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ToolCallError::ExecutionFailed(format!(
                    "Timed out waiting for remote tool '{tool_name}' on host '{server_id}'"
                )));
            }
            let Some((ws_msg, _)) = tokio::time::timeout(remaining, rx.recv())
                .await
                .map_err(|_| {
                    ToolCallError::ExecutionFailed(format!(
                        "Timed out waiting for remote tool '{tool_name}' on host '{server_id}'"
                    ))
                })?
            else {
                return Err(ToolCallError::ExecutionFailed(format!(
                    "Routed channel to host '{server_id}' closed before tool response"
                )));
            };
            let Some(inner) = parse_routed_channel_msg(ws_msg, &route_id)? else {
                continue;
            };
            let session_msg = unwrap_session_msg(&inner);
            let msg_type = session_msg.get("type").and_then(Value::as_str);
            if msg_type == Some("lyrel.mcp.tool_call.response") {
                let payload = session_msg.get("payload").unwrap_or(session_msg);
                if payload.get("requestId").and_then(Value::as_str) != Some(req_id.as_str()) {
                    continue;
                }
                if payload.get("ok").and_then(Value::as_bool) == Some(false)
                    || payload.get("error").is_some_and(|e| !e.is_null())
                {
                    let err_msg = payload
                        .get("error")
                        .and_then(|e| {
                            e.as_str()
                                .or_else(|| e.get("message").and_then(Value::as_str))
                        })
                        .unwrap_or("Remote tool execution failed");
                    return Err(ToolCallError::ExecutionFailed(err_msg.to_owned()));
                }
                return Ok(payload.get("result").cloned().unwrap_or(Value::Null));
            }
            if msg_type == Some("rpc_error")
                && session_msg
                    .pointer("/payload/requestId")
                    .and_then(Value::as_str)
                    == Some(req_id.as_str())
            {
                let err_msg = session_msg
                    .pointer("/payload/message")
                    .and_then(Value::as_str)
                    .unwrap_or("Remote tool RPC failed");
                return Err(ToolCallError::ExecutionFailed(err_msg.to_owned()));
            }
        }
    }

    async fn exec_create_agent(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let raw_provider = req_str(args, "provider")?;
        let (provider, model_from_provider) = split_provider_model(raw_provider);
        let prompt = args
            .get("initialPrompt")
            .or_else(|| args.get("prompt"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "initialPrompt is required".to_owned())?
            .to_owned();
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let settings = args.get("settings").and_then(Value::as_object);
        let mode = settings
            .and_then(|s| s.get("modeId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let thinking = settings
            .and_then(|s| s.get("thinkingOptionId"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let provider_options = settings
            .and_then(|s| s.get("features"))
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();

        let (workspace_id, cwd) = if let Some(ws_id) = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws = self
                .workspaces
                .get(ws_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("Workspace {ws_id} not found"))?;
            (Some(ws.workspace_id), ws.cwd)
        } else if let Some(cwd_arg) = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws = self
                .workspaces
                .create_directory_workspace(None, Path::new(cwd_arg), None, false, false)
                .map_err(|e| e.to_string())?;
            (Some(ws.workspace_id), ws.cwd)
        } else if let Some(aid) = caller_agent_id
            && let Ok(Some(caller)) = self.agents.get_agent(aid)
        {
            (caller.workspace_id, caller.cwd)
        } else {
            let cwd_path = std::env::current_dir().map_err(|e| e.to_string())?;
            let ws = self
                .workspaces
                .create_directory_workspace(None, &cwd_path, None, false, false)
                .map_err(|e| e.to_string())?;
            (Some(ws.workspace_id), ws.cwd)
        };

        let background = args
            .get("background")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let detached = args
            .get("detached")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let created = self
            .agents
            .create_agent(CreateAgentInput {
                id: None,
                provider: normalize_provider_id(&provider).to_owned(),
                cwd,
                workspace_id,
                title,
                model: model_from_provider,
                mode,
                thinking,
                provider_options,
                tool_policy: ToolPolicy {
                    preapproved: Vec::new(),
                    unmatched: UnmatchedToolPolicy::Allow,
                    deny_message: None,
                },
                background,
                internal: false,
                parent_agent_id: if detached {
                    None
                } else {
                    caller_agent_id.map(ToOwned::to_owned)
                },
            })
            .await
            .map_err(|e| e.to_string())?;

        if let Some(labels_obj) = args.get("labels").and_then(Value::as_object) {
            let labels: BTreeMap<String, String> = labels_obj
                .iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                .collect();
            if !labels.is_empty() {
                let _ = self
                    .agents
                    .update_agent_metadata(&created.id, None, Some(labels))
                    .await;
            }
        }

        let _ = self
            .agents
            .send_message(
                &created.id,
                AgentPromptInput {
                    text: prompt,
                    client_message_id: None,
                    attachments: Vec::new(),
                    source_agent_id: caller_agent_id.map(ToOwned::to_owned),
                    author: None,
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;

        let latest = self
            .agents
            .get_agent(&created.id)
            .ok()
            .flatten()
            .unwrap_or(created);

        Ok(json!({
            "agentId": latest.id,
            "type": latest.provider,
            "status": latest.status,
            "cwd": latest.cwd,
            "workspaceId": latest.workspace_id,
            "currentModeId": latest.mode,
            "availableModes": [],
            "detached": detached,
            "subscribed": false,
        }))
    }

    async fn exec_send_agent_prompt(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let text = args
            .get("prompt")
            .or_else(|| args.get("text"))
            .and_then(Value::as_str)
            .ok_or_else(|| "'prompt' is required".to_owned())?
            .to_owned();
        if let Some(mode) = args
            .get("sessionMode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ = self
                .agents
                .set_mode(&agent_id, mode.to_owned())
                .await
                .map_err(|e| e.to_string())?;
        }
        let urgency = match args.get("activeTurnBehavior").and_then(Value::as_str) {
            Some("steer") => Some("steer"),
            Some("interrupt") => Some("interrupt"),
            Some("queue") => None,
            _ => None,
        };
        let outcome = self
            .agents
            .send_message(
                &agent_id,
                AgentPromptInput {
                    text,
                    client_message_id: None,
                    attachments: Vec::new(),
                    source_agent_id: None,
                    author: None,
                },
                urgency,
            )
            .await
            .map_err(|e| e.to_string())?;
        let status = self
            .agents
            .runtime_status(&agent_id)
            .or_else(|| {
                self.agents
                    .get_agent(&agent_id)
                    .ok()
                    .flatten()
                    .map(|a| a.status)
            })
            .unwrap_or(AgentStatus::Idle);
        let disposition = match outcome {
            SendMessageOutcome::Started { .. } => "turn_started",
            SendMessageOutcome::Steered(_) => "steered",
            SendMessageOutcome::Queued { .. } => "queued",
            SendMessageOutcome::OutOfBand(_) => "out_of_band",
        };
        Ok(json!({
            "success": true,
            "disposition": disposition,
            "status": status,
        }))
    }

    fn exec_get_agent_status(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let record = self
            .agents
            .get_agent(&agent_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Agent {agent_id} not found"))?;
        let pending = self.agents.pending_permissions(&agent_id);
        let status = self
            .agents
            .runtime_status(&agent_id)
            .unwrap_or(record.status);
        Ok(json!({
            "status": status,
            "snapshot": {
                "id": record.id,
                "provider": record.provider,
                "cwd": record.cwd,
                "workspaceId": record.workspace_id,
                "title": record.title,
                "status": status,
                "model": record.model,
                "currentModeId": record.mode,
                "thinking": record.thinking,
                "labels": record.labels,
                "pendingPermissions": pending,
                "createdAt": record.created_at,
                "updatedAt": record.updated_at,
                "archivedAt": record.archived_at,
            }
        }))
    }

    fn exec_get_agent_activity(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let record = self
            .agents
            .get_agent(&agent_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("Agent {agent_id} not found"))?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(200)
            .clamp(1, 1000) as usize;
        let page = self
            .agents
            .fetch_timeline(
                &agent_id,
                &TimelineFetchOptions {
                    direction: TimelineFetchDirection::Tail,
                    cursor: None,
                    limit: Some(limit),
                    whole_turns: false,
                    supports_rewind_operations: false,
                },
            )
            .map_err(|e| e.to_string())?;
        let lines: Vec<String> = page
            .rows
            .iter()
            .map(|r| {
                let kind = r.item.get("type").and_then(Value::as_str).unwrap_or("event");
                let text = r
                    .item
                    .get("text")
                    .or_else(|| r.item.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if text.is_empty() {
                    format!("[{kind}]")
                } else {
                    format!("[{kind}] {text}")
                }
            })
            .collect();
        Ok(json!({
            "agentId": agent_id,
            "updateCount": page.rows.len(),
            "currentModeId": record.mode,
            "content": lines.join("\n"),
        }))
    }

    fn exec_list_agents(&self, args: &Value) -> Result<Value, String> {
        let include_archived = args
            .get("includeArchived")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_background = args
            .get("includeBackground")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let workspace_id = args
            .get("workspaceId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let cwd_filter = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let statuses: Option<HashSet<&str>> = args.get("statuses").and_then(Value::as_array).map(|a| {
            a.iter().filter_map(Value::as_str).collect()
        });
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(20)
            .clamp(1, 100) as usize;

        let mut agents = self
            .agents
            .list_agents(include_background, false)
            .map_err(|e| e.to_string())?;
        if include_archived {
            let archived = self
                .agents
                .list_archived(200, include_background)
                .map_err(|e| e.to_string())?;
            for a in archived {
                if !a.internal && !agents.iter().any(|x| x.id == a.id) {
                    agents.push(a);
                }
            }
        }
        let filtered: Vec<_> = agents
            .into_iter()
            .filter(|a| workspace_id.is_none_or(|ws| a.workspace_id.as_deref() == Some(ws)))
            .filter(|a| cwd_filter.is_none_or(|c| path_starts_with(&a.cwd, c)))
            .filter(|a| {
                statuses
                    .as_ref()
                    .is_none_or(|set| set.contains(a.status.as_str()))
            })
            .filter(|a| {
                query.as_deref().is_none_or(|q| {
                    a.id.to_ascii_lowercase().contains(q)
                        || a.provider.to_ascii_lowercase().contains(q)
                        || a.cwd.to_ascii_lowercase().contains(q)
                        || a.title
                            .as_deref()
                            .is_some_and(|t| t.to_ascii_lowercase().contains(q))
                })
            })
            .collect();
        let total_count = filtered.len();
        let has_more = total_count > limit;
        let items: Vec<Value> = filtered
            .into_iter()
            .take(limit)
            .map(|a| {
                json!({
                    "id": a.id,
                    "title": a.title,
                    "provider": a.provider,
                    "model": a.model,
                    "status": a.status,
                    "cwd": a.cwd,
                    "workspaceId": a.workspace_id,
                    "labels": a.labels,
                    "createdAt": a.created_at,
                    "updatedAt": a.updated_at,
                    "archivedAt": a.archived_at,
                })
            })
            .collect();
        Ok(json!({
            "agents": items,
            "totalCount": total_count,
            "hasMore": has_more,
        }))
    }

    async fn exec_update_agent(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let labels = args
            .get("labels")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_owned())))
                    .collect::<BTreeMap<String, String>>()
            });
        if name.is_some() || labels.is_some() {
            let _ = self
                .agents
                .update_agent_metadata(&agent_id, name, labels)
                .await
                .map_err(|e| e.to_string())?;
        }
        if let Some(settings) = args.get("settings").and_then(Value::as_object) {
            let patch = AgentConfigPatch {
                model: settings
                    .get("model")
                    .map(|v| v.as_str().map(ToOwned::to_owned)),
                mode: settings
                    .get("modeId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                thinking: settings
                    .get("thinkingOptionId")
                    .map(|v| v.as_str().map(ToOwned::to_owned)),
                options: settings
                    .get("features")
                    .and_then(Value::as_object)
                    .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect()),
                expected_provider: None,
            };
            let _ = self
                .agents
                .apply_agent_config(&agent_id, patch)
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(json!({ "success": true }))
    }

    fn exec_list_pending_permissions(&self) -> Result<Value, String> {
        let agents = self
            .agents
            .list_agents(true, false)
            .map_err(|e| e.to_string())?;
        let mut permissions = Vec::new();
        for a in agents {
            let pending = self.agents.pending_permissions(&a.id);
            for req in pending {
                permissions.push(json!({
                    "agentId": a.id,
                    "status": a.status,
                    "request": req,
                }));
            }
        }
        Ok(json!({ "permissions": permissions }))
    }

    async fn exec_respond_to_permission(&self, args: &Value) -> Result<Value, String> {
        let raw_id = req_str(args, "agentId")?;
        let agent_id = self.resolve_agent_id(raw_id)?;
        let request_id = req_str(args, "requestId")?.to_owned();
        let resp_obj = args
            .get("response")
            .and_then(Value::as_object)
            .ok_or_else(|| "'response' object is required".to_owned())?;
        let option_id = resp_obj
            .get("optionId")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let cancelled = resp_obj
            .get("cancelled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let message = resp_obj
            .get("message")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        self.agents
            .respond_permission(
                &agent_id,
                PermissionResponse {
                    permission_id: request_id,
                    option_id,
                    cancelled,
                    message,
                    answers: Vec::new(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({ "success": true }))
    }

    async fn exec_list_providers(&self) -> Result<Value, String> {
        let snap = self
            .provider_snapshots
            .get_snapshot(None, None, &[], None, false, CancellationToken::new())
            .await
            .map_err(|e| e.to_string())?;
        let providers: Vec<Value> = snap
            .entries
            .into_iter()
            .map(|e| {
                let status = if e.available { "available" } else { "unavailable" };
                let modes = e
                    .catalog
                    .as_ref()
                    .map(|c| serde_json::to_value(&c.modes).unwrap_or_else(|_| json!([])))
                    .unwrap_or_else(|| json!([]));
                json!({
                    "id": e.provider,
                    "label": e.label,
                    "description": e.description.unwrap_or_default(),
                    "enabled": e.enabled,
                    "modes": modes,
                    "status": status,
                    "error": e.error,
                })
            })
            .collect();
        Ok(json!({ "providers": providers }))
    }

    async fn exec_list_models(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let provider = req_str(args, "provider")?.to_owned();
        let cwd = caller_agent_id
            .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
            .map(|a| a.cwd);
        let filter = vec![provider.clone()];
        let snap = self
            .provider_snapshots
            .get_snapshot(
                cwd.as_deref(),
                None,
                &[],
                Some(&filter),
                false,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let models = snap
            .entries
            .into_iter()
            .find(|e| e.provider == normalize_provider_id(&provider))
            .and_then(|e| e.catalog)
            .map(|c| c.models)
            .unwrap_or_default();
        Ok(json!({ "provider": provider, "models": models }))
    }

    fn exec_list_profiles(&self) -> Result<Value, String> {
        let cfg = DaemonConfigStore::open(&self.lyrel_home).get();
        let profiles = cfg
            .get("agentProfiles")
            .cloned()
            .unwrap_or_else(|| json!([]));
        Ok(json!({ "profiles": profiles }))
    }

    async fn exec_inspect_provider(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let raw = req_str(args, "provider")?;
        let (provider_id, selected_model) = split_provider_model(raw);
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
            .or_else(|| {
                caller_agent_id
                    .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                    .map(|a| a.cwd)
            });
        let filter = vec![provider_id.clone()];
        let snap = self
            .provider_snapshots
            .get_snapshot(
                cwd.as_deref(),
                None,
                &[],
                Some(&filter),
                false,
                CancellationToken::new(),
            )
            .await
            .map_err(|e| e.to_string())?;
        let entry = snap
            .entries
            .into_iter()
            .find(|e| e.provider == normalize_provider_id(&provider_id))
            .ok_or_else(|| format!("Provider '{provider_id}' not found"))?;
        let modes = entry
            .catalog
            .as_ref()
            .map(|c| serde_json::to_value(&c.modes).unwrap_or_else(|_| json!([])))
            .unwrap_or_else(|| json!([]));
        let features = entry
            .catalog
            .as_ref()
            .map(|c| serde_json::to_value(&c.controls).unwrap_or_else(|_| json!([])))
            .unwrap_or_else(|| json!([]));
        Ok(json!({
            "provider": entry.provider,
            "label": entry.label,
            "description": entry.description,
            "enabled": entry.enabled,
            "status": if entry.available { "available" } else { "unavailable" },
            "modes": modes,
            "selectedModel": selected_model,
            "features": features,
        }))
    }

    async fn exec_list_terminals(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
        let cwd_opt = if all {
            None
        } else {
            args.get("cwd")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    caller_agent_id
                        .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                        .map(|a| a.cwd)
                })
        };
        let list = self
            .terminals
            .list_terminals(cwd_opt.as_deref(), None)
            .await
            .map_err(|e| e.to_string())?;
        let terminals: Vec<Value> = list
            .into_iter()
            .map(|t| {
                json!({
                    "id": t.terminal_id,
                    "name": t.title,
                    "cwd": t.cwd,
                })
            })
            .collect();
        Ok(json!({ "terminals": terminals }))
    }

    async fn exec_create_terminal(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let caller = caller_agent_id.and_then(|aid| self.agents.get_agent(aid).ok().flatten());
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| caller.as_ref().map(|a| a.cwd.clone()))
            .ok_or_else(|| "cwd is required".to_owned())?;
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let info = self
            .terminals
            .create_terminal(CreateDaemonTerminalParams {
                cwd,
                workspace_id: caller.as_ref().and_then(|a| a.workspace_id.clone()),
                name,
                agent_id: caller_agent_id.map(ToOwned::to_owned),
                command: None,
                args: None,
                profile_id: None,
                rows: 24,
                cols: 80,
            })
            .await
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": info.terminal_id,
            "name": info.title,
            "cwd": info.cwd,
        }))
    }

    async fn exec_capture_terminal(&self, args: &Value) -> Result<Value, String> {
        let tid = req_str(args, "terminalId")?;
        let scrollback = args
            .get("scrollback")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let start = if scrollback {
            Some(0)
        } else {
            args.get("start").and_then(Value::as_i64)
        };
        let end = args.get("end").and_then(Value::as_i64);
        let strip_ansi = args
            .get("stripAnsi")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let text = self
            .terminals
            .capture_terminal(tid, start, end, strip_ansi)
            .await
            .map_err(|e| e.to_string())?;
        let lines: Vec<&str> = if text.is_empty() {
            Vec::new()
        } else {
            text.lines().collect()
        };
        let total_lines = lines.len();
        Ok(json!({
            "terminalId": tid,
            "lines": lines,
            "totalLines": total_lines,
        }))
    }

    fn exec_send_terminal_keys(&self, args: &Value) -> Result<Value, String> {
        let tid = req_str(args, "terminalId")?;
        let keys = req_str(args, "keys")?;
        let literal = args
            .get("literal")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let encoded = if literal {
            keys.to_owned()
        } else {
            encode_terminal_key(keys)
        };
        self.terminals
            .write_input(tid, encoded.as_bytes())
            .map_err(|e| e.to_string())?;
        Ok(json!({ "success": true }))
    }

    fn exec_list_schedules(&self) -> Result<Value, String> {
        let list = self.schedules.list().map_err(|e| e.to_string())?;
        let filtered: Vec<Value> = list
            .into_iter()
            .filter(|s| matches!(s.target, ScheduleTarget::NewAgent { .. }))
            .map(|s| {
                json!({
                    "id": s.id,
                    "name": s.name,
                    "prompt": s.prompt,
                    "cadence": s.cadence,
                    "status": s.status,
                    "runCount": s.run_count,
                    "maxRuns": s.max_runs,
                    "nextRunAt": s.next_run_at,
                    "lastRunAt": s.last_run_at,
                    "lastError": s.last_error,
                    "expiresAt": s.expires_at,
                    "archiveOnFinish": s.archive_on_finish,
                })
            })
            .collect();
        Ok(json!({ "schedules": filtered }))
    }

    fn exec_create_schedule(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let prompt = req_str(args, "prompt")?.to_owned();
        let cron = req_str(args, "cron")?.to_owned();
        let timezone = args
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let name = args
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let raw_provider = req_str(args, "provider")?;
        let (provider, model) = split_provider_model(raw_provider);
        let mut cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| {
                caller_agent_id
                    .and_then(|aid| self.agents.get_agent(aid).ok().flatten())
                    .map(|a| a.cwd)
            })
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| ".".to_owned())
            });
        if let Some(isolation) = args.get("isolation").and_then(Value::as_str) {
            match isolation {
                "local" => {}
                "worktree" => {
                    let outcome = create_managed_workspace(
                        &self.lyrel_home,
                        &self.workspaces,
                        CreateWorkspaceOptions {
                            explicit_id: None,
                            project_id: None,
                            isolation: WorkspaceIsolation::NewWorktree {
                                repo_root: PathBuf::from(&cwd),
                                base_ref: "HEAD".to_owned(),
                                branch_action: BranchAction::BranchOff,
                                branch_name: None,
                            },
                            title: name.clone(),
                            background: true,
                            internal: false,
                        },
                    )
                    .map_err(|e| e.to_string())?;
                    cwd = outcome.workspace.cwd;
                }
                other => return Err(format!("Invalid isolation '{other}'")),
            }
        }
        let expires_at = match args.get("expiresIn").and_then(Value::as_str) {
            Some(dur) => Some(parse_schedule_expires_in(dur)?),
            None => None,
        };
        let created = self
            .schedules
            .create(CreateScheduleInput {
                name,
                prompt,
                cadence: ScheduleCadence::Cron {
                    expression: cron,
                    timezone,
                },
                target: ScheduleTarget::NewAgent {
                    cwd,
                    provider: Some(normalize_provider_id(&provider).to_owned()),
                    model,
                    mode_id: None,
                },
                max_runs: args.get("maxRuns").and_then(Value::as_u64),
                expires_at,
                archive_on_finish: args.get("archiveOnFinish").and_then(Value::as_bool),
            })
            .map_err(|e| e.to_string())?;
        Ok(json!({
            "id": created.record.id,
            "name": created.record.name,
            "prompt": created.record.prompt,
            "cadence": created.record.cadence,
            "target": created.record.target,
            "status": created.record.status,
            "runCount": created.record.run_count,
            "maxRuns": created.record.max_runs,
            "nextRunAt": created.record.next_run_at,
            "expiresAt": created.record.expires_at,
            "archiveOnFinish": created.record.archive_on_finish,
        }))
    }

    fn exec_update_schedule(&self, args: &Value) -> Result<Value, String> {
        let id = req_str(args, "id")?;
        let timezone = args
            .get("timezone")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let cron = args
            .get("cron")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        if timezone.is_some() && cron.is_none() {
            return Err("timezone can only be used with cron".to_owned());
        }
        let cadence = cron.map(|expression| ScheduleCadence::Cron {
            expression,
            timezone,
        });
        let clear_expires_at = args
            .get("clearExpires")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let expires_in = args.get("expiresIn").and_then(Value::as_str);
        if expires_in.is_some() && clear_expires_at {
            return Err("Specify at most one of expiresIn or clearExpires".to_owned());
        }
        let expires_at = match expires_in {
            Some(dur) => Some(parse_schedule_expires_in(dur)?),
            None => None,
        };
        let mut cfg = serde_json::Map::new();
        if let Some(raw_provider) = args.get("provider").and_then(Value::as_str) {
            let (prov, model_from_provider) = split_provider_model(raw_provider);
            cfg.insert(
                "provider".to_owned(),
                json!(normalize_provider_id(&prov)),
            );
            if args.get("model").is_none()
                && let Some(m) = model_from_provider
            {
                cfg.insert("model".to_owned(), json!(m));
            }
        }
        if let Some(model_val) = args.get("model") {
            cfg.insert("model".to_owned(), model_val.clone());
        }
        if let Some(mode_val) = args.get("mode") {
            cfg.insert("modeId".to_owned(), mode_val.clone());
        }
        if let Some(cwd_val) = args.get("cwd").and_then(Value::as_str) {
            cfg.insert("cwd".to_owned(), json!(cwd_val.trim()));
        }
        let new_agent_config = if cfg.is_empty() {
            None
        } else {
            Some(Value::Object(cfg))
        };
        let updated = self
            .schedules
            .update(
                id,
                UpdateScheduleInput {
                    name: args
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    prompt: args
                        .get("prompt")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    cadence,
                    new_agent_config,
                    max_runs: args.get("maxRuns").and_then(Value::as_u64),
                    expires_at,
                    archive_on_finish: args.get("archiveOnFinish").and_then(Value::as_bool),
                    clear_max_runs: args.get("maxRuns").is_some_and(Value::is_null),
                    clear_expires_at,
                },
            )
            .map_err(|e| e.to_string())?;
        let _ = ScheduleStatus::Active;
        serde_json::to_value(updated).map_err(|e| e.to_string())
    }

    fn exec_create_heartbeat(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let agent_id = caller_agent_id
            .ok_or_else(|| "create_heartbeat requires an agent-scoped session".to_owned())?;
        let prompt = req_str(args, "prompt")?.to_owned();
        let cron = req_str(args, "cron")?.to_owned();
        let label = args
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("Heartbeat")
            .to_owned();
        let store: &HeartbeatStore = self.agents.heartbeats();
        let rec = store
            .create(CreateHeartbeatInput {
                agent_id: agent_id.to_owned(),
                label,
                cron,
                prompt,
                enabled: true,
            })
            .map_err(|e| e.to_string())?;
        serde_json::to_value(rec).map_err(|e| e.to_string())
    }

    fn exec_delete_heartbeat(
        &self,
        caller_agent_id: Option<&str>,
        args: &Value,
    ) -> Result<Value, String> {
        let agent_id = caller_agent_id
            .ok_or_else(|| "delete_heartbeat requires an agent-scoped session".to_owned())?;
        let id = req_str(args, "id")?;
        let deleted = self
            .agents
            .heartbeats()
            .delete(agent_id, id)
            .map_err(|e| e.to_string())?;
        if !deleted {
            return Err(format!("Heartbeat {id} not found"));
        }
        Ok(json!({ "success": true }))
    }
}

fn parse_routed_channel_msg(ws_msg: WsMessage, route_id: &str) -> Result<Option<Value>, ToolCallError> {
    let text = match ws_msg {
        WsMessage::Text(txt) => txt,
        WsMessage::Close(_) => {
            return Err(ToolCallError::ExecutionFailed(
                "Remote host routed socket closed".to_owned(),
            ));
        }
        _ => return Ok(None),
    };
    let outer: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    let session_msg = unwrap_session_msg(&outer);
    let msg_type = session_msg.get("type").and_then(Value::as_str);
    if msg_type == Some("hosts.route.closed")
        && session_msg
            .pointer("/payload/subscriptionId")
            .and_then(Value::as_str)
            == Some(route_id)
    {
        let code = session_msg
            .pointer("/payload/code")
            .and_then(Value::as_str)
            .unwrap_or("host_offline");
        let message = session_msg
            .pointer("/payload/message")
            .and_then(Value::as_str)
            .unwrap_or("Remote host route closed");
        return Err(ToolCallError::ExecutionFailed(format!(
            "Remote host route closed ({code}): {message}"
        )));
    }
    if msg_type == Some("hosts.route.frame")
        && session_msg
            .pointer("/payload/subscriptionId")
            .and_then(Value::as_str)
            == Some(route_id)
        && let Some(raw_data) = session_msg.pointer("/payload/data").and_then(Value::as_str)
    {
        let inner: Value = serde_json::from_str(raw_data).map_err(|e| {
            ToolCallError::ExecutionFailed(format!("Invalid JSON frame from remote host: {e}"))
        })?;
        return Ok(Some(inner));
    }
    Ok(None)
}

fn unwrap_session_msg(val: &Value) -> &Value {
    if val.get("type").and_then(Value::as_str) == Some("session")
        && let Some(inner) = val.get("message")
    {
        return inner;
    }
    val
}

fn parse_schedule_expires_in(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("expiresIn cannot be empty".to_owned());
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit())
        .ok_or_else(|| format!("Invalid duration '{trimmed}'; expected suffix like s, m, h, d, w"))?;
    let (num_part, unit_part) = trimmed.split_at(split_idx);
    let amount: i64 = num_part
        .parse()
        .ok()
        .filter(|&v| v > 0)
        .ok_or_else(|| format!("Invalid duration '{trimmed}'"))?;
    let secs = match unit_part.trim().to_ascii_lowercase().as_str() {
        "ms" => (amount / 1000).max(1),
        "s" => amount,
        "m" => amount.saturating_mul(60),
        "h" => amount.saturating_mul(3600),
        "d" => amount.saturating_mul(86_400),
        "w" => amount.saturating_mul(604_800),
        other => return Err(format!("Unsupported duration unit '{other}' in '{trimmed}'")),
    };
    Ok((Utc::now() + chrono::Duration::seconds(secs)).to_rfc3339())
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("'{key}' is required"))
}

fn split_provider_model(raw: &str) -> (String, Option<String>) {
    if let Some((p, m)) = raw.split_once('/') {
        let p = p.trim();
        let m = m.trim();
        if !p.is_empty() && !m.is_empty() {
            return (p.to_owned(), Some(m.to_owned()));
        }
    }
    (raw.trim().to_owned(), None)
}

fn path_starts_with(path: &str, base: &str) -> bool {
    let norm_p = path.replace('\\', "/").to_ascii_lowercase();
    let norm_b = base
        .trim_end_matches(['/', '\\'])
        .replace('\\', "/")
        .to_ascii_lowercase();
    norm_p == norm_b || norm_p.starts_with(&format!("{norm_b}/"))
}

fn encode_terminal_key(key: &str) -> String {
    match key {
        "Enter" => "\r".to_owned(),
        "Tab" => "\t".to_owned(),
        "Escape" => "\x1b".to_owned(),
        "Space" => " ".to_owned(),
        "BSpace" => "\x7f".to_owned(),
        "Up" => "\x1b[A".to_owned(),
        "Down" => "\x1b[B".to_owned(),
        "Right" => "\x1b[C".to_owned(),
        "Left" => "\x1b[D".to_owned(),
        "Home" => "\x1b[H".to_owned(),
        "End" => "\x1b[F".to_owned(),
        _ if key.starts_with("C-") && key.len() == 3 => {
            let ch = key.as_bytes()[2].to_ascii_lowercase();
            if ch.is_ascii_lowercase() {
                String::from((ch - b'a' + 1) as char)
            } else {
                key.to_owned()
            }
        }
        _ => key.to_owned(),
    }
}
