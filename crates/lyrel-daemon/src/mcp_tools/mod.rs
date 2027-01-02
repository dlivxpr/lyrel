//! Unified `LyrelToolCatalog`, per-agent MCP token registry, JSON-RPC 2.0 codec,
//! and local/cross-host tool execution handlers shared between native-tool providers,
//! `/_internal/mcp/agents`, and the permission-projected external `/mcp` endpoint.

pub mod definitions;
pub mod group_policy;
pub mod jsonrpc_framing;
pub mod local_executor;
pub mod remote_host_executor;
pub mod token_registry;

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::mcp_server::McpServerAuthKind;
use serde_json::{Value, json};

use crate::access::AccessService;
use crate::agents::AgentManager;
use crate::agents::ToolPolicyDecision;
use crate::browser_tools::BrowserHostRegistry;
use crate::connected_hosts::ConnectedHostsService;
use crate::forge::ForgeRegistry;
use crate::provider_snapshots::ProviderSnapshotManager;
use crate::schedules::{ScheduleService, execute_schedule_tool};
use crate::terminal_service::TerminalService;
use crate::workspace_scripts::WorkspaceScriptManager;
use crate::workspaces::WorkspaceRegistry;

use self::definitions::default_tool_definitions;
use self::local_executor::LiveCatalogRuntime;

pub use self::group_policy::{
    EXTERNAL_HARD_EXCLUDED_TOOLS, ToolDefinition, ToolFilter, ToolGroup,
    disable_browser_tools_filter, external_tool_required_permission,
    is_external_tool_hard_excluded,
};
pub use self::jsonrpc_framing::{
    McpHttpReply, handle_external_mcp_json_rpc, handle_external_mcp_json_rpc_async,
    handle_mcp_json_rpc, handle_mcp_json_rpc_async,
};
pub use self::token_registry::{AgentMcpBinding, ToolCatalogTokenRegistry};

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
