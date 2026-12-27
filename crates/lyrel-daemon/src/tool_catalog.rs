//! Unified `LyrelToolCatalog`, per-agent MCP token registry, and HTTP MCP adapter logic
//! shared between native-tool providers and the `/_internal/mcp/agents` fallback endpoint.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use lyrel_protocol::envelope::DaemonPermission;
use lyrel_protocol::session::mcp_server::McpServerAuthKind;

use crate::agent_types::{McpSessionEndpoint, ToolPolicy, ToolPolicyDecision};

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

/// Returns `true` if a tool must ALWAYS be excluded from the external `/mcp` surface.
pub fn is_external_tool_hard_excluded(name: &str, group: ToolGroup) -> bool {
    matches!(group, ToolGroup::Voice | ToolGroup::Browser)
        || EXTERNAL_HARD_EXCLUDED_TOOLS.contains(&name)
}

/// Required [`DaemonPermission`] for invoking `tool` through the external `/mcp` surface.
pub fn external_tool_required_permission(tool: &ToolDefinition) -> Option<DaemonPermission> {
    if tool.internal_only || is_external_tool_hard_excluded(&tool.name, tool.group) {
        return None;
    }
    if let Some(perm) = tool.required_permission {
        return Some(perm);
    }
    Some(match (tool.group, tool.name.as_str()) {
        (ToolGroup::ChangeRequests, _) => DaemonPermission::WorkspaceRead,
        (ToolGroup::Schedules, "schedules_list") => DaemonPermission::DaemonRead,
        (ToolGroup::Schedules, _) => DaemonPermission::AutomationManage,
        (ToolGroup::Orchestration, _) => DaemonPermission::WorkspaceWrite,
        (ToolGroup::Voice | ToolGroup::Browser, _) => return None,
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

/// Single-source-of-truth tool catalog consumed by native-tool providers,
/// `/_internal/mcp/agents`, and the permission-projected external `/mcp` endpoint.
#[derive(Clone)]
pub struct LyrelToolCatalog {
    tools: Vec<ToolDefinition>,
    executor: ToolExecutor,
    external_executor: Option<ExternalToolExecutor>,
}

impl std::fmt::Debug for LyrelToolCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LyrelToolCatalog")
            .field("tool_count", &self.tools.len())
            .finish()
    }
}

impl LyrelToolCatalog {
    /// Builds a catalog with explicit tool definitions and an execution callback.
    pub fn new(tools: Vec<ToolDefinition>, executor: ToolExecutor) -> Self {
        Self {
            tools,
            executor,
            external_executor: None,
        }
    }

    /// Overrides the external `/mcp` tool execution handler while preserving definitions.
    pub fn with_external_executor(mut self, executor: ExternalToolExecutor) -> Self {
        self.external_executor = Some(executor);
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
        let _tool = self
            .get_external(tool_name, &caller.permissions)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        if let Some(ref ext_exec) = self.external_executor {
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

    /// Invokes a tool bound to `binding`, enforcing visibility and centralized [`ToolPolicy`].
    pub fn invoke(
        &self,
        binding: &AgentMcpBinding,
        tool_name: &str,
        arguments: Value,
    ) -> Result<Value, ToolCallError> {
        let _tool = self
            .get_filtered(tool_name, &binding.filter)
            .ok_or_else(|| ToolCallError::NotFound(tool_name.to_owned()))?;
        let decision = binding
            .tool_policy
            .evaluate(tool_name)
            .map_err(|err| ToolCallError::PolicyInvalid(err.to_string()))?;
        match decision {
            ToolPolicyDecision::Allow => (self.executor)(binding, tool_name, arguments)
                .map_err(ToolCallError::ExecutionFailed),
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
}

impl ToolCallError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotFound(_) => "tool_not_found",
            Self::PolicyInvalid(_) => "invalid_tool_policy",
            Self::ApprovalRequired { .. } => "permission_required",
            Self::Denied { .. } => "tool_denied",
            Self::ExecutionFailed(_) => "tool_execution_failed",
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
        }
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
        let mut raw = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut raw) {
            eprintln!("[tool_catalog] OS CSPRNG failed while issuing MCP token: {err}");
            self.revoke_agent(agent_id);
            return None;
        }
        let token = format!("lyrel_mcp_{}", URL_SAFE_NO_PAD.encode(raw));
        let token_hash = hash_token(&token);
        let binding = AgentMcpBinding {
            agent_id: agent_id.to_owned(),
            filter,
            tool_policy,
        };
        let mut guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        guard.insert(
            agent_id.to_owned(),
            StoredTokenEntry {
                token_hash,
                binding,
            },
        );
        Some(McpSessionEndpoint {
            url: endpoint_url.to_owned(),
            token,
        })
    }

    /// Updates the stored `ToolPolicy` for an active agent token binding.
    pub fn update_policy(&self, agent_id: &str, tool_policy: ToolPolicy) {
        let mut guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = guard.get_mut(agent_id) {
            entry.binding.tool_policy = tool_policy;
        }
    }

    /// Looks up an agent binding using constant-time SHA-256 digest comparison across all tokens.
    pub fn lookup_constant_time(&self, candidate_token: &str) -> Option<AgentMcpBinding> {
        let candidate_hash = hash_token(candidate_token);
        let guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        let mut matched: Option<AgentMcpBinding> = None;
        for entry in guard.values() {
            let eq = constant_time_eq(&entry.token_hash, &candidate_hash);
            if eq {
                matched = Some(entry.binding.clone());
            }
        }
        matched
    }

    /// Revokes any MCP bearer token held by `agent_id`.
    pub fn revoke_agent(&self, agent_id: &str) -> bool {
        self.by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id)
            .is_some()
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

fn default_tool_definitions() -> Vec<ToolDefinition> {
    vec![
        // Voice group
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
        // Browser group
        tool_def(
            "browser_navigate",
            ToolGroup::Browser,
            "Navigate the workspace browser tab to a URL.",
            json!({
                "type": "object",
                "properties": { "url": { "type": "string" } },
                "required": ["url"]
            }),
            false,
        ),
        tool_def(
            "browser_snapshot",
            ToolGroup::Browser,
            "Capture a structured accessibility snapshot of the active browser page.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
        // Orchestration group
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
        // Schedules group
        tool_def(
            "schedules_list",
            ToolGroup::Schedules,
            "List configured cron schedules for the current host.",
            json!({ "type": "object", "properties": {} }),
            false,
        ),
        tool_def(
            "schedules_create",
            ToolGroup::Schedules,
            "Create a cron schedule that spawns an agent session.",
            json!({
                "type": "object",
                "properties": {
                    "cron": { "type": "string" },
                    "prompt": { "type": "string" }
                },
                "required": ["cron", "prompt"]
            }),
            false,
        ),
        // Change requests group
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
    ]
}
