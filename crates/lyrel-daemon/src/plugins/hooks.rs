//! All 27 plugin lifecycle hooks (`subject.operation.position`) dispatcher and fail-closed
//! single-value `launchWrap` validator/merger.
//!
//! Timing classes mirror `lyrel_plugin_sdk::hooks::PluginHookTiming`:
//! - **12 blocking `before`**: awaited sequentially in deterministic plugin-ID order; any
//!   `HookDecision::Block`, handler error, timeout, or IPC failure aborts the operation.
//! - **1 blocking `after`** (`worktree.create.after`): awaited sequentially; failures propagate.
//! - **14 fire-and-forget**: dispatched detached with a bounded timeout so slow, failing, or
//!   crashing plugins never block main daemon flows.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use lyrel_plugin_sdk::extensions::{
    AGENT_TOOL_RPC_PREFIX, AgentToolDescriptor, AgentToolResult, is_valid_agent_tool_name,
};
use lyrel_plugin_sdk::hooks::{
    HookDecision, LaunchWrap as SdkLaunchWrap, PluginHookName, PluginHookTiming,
};
use lyrel_plugin_sdk::protocol::{IpcControlMessage, RpcCaller};
use lyrel_protocol::session::plugins::PluginLogLevel;
use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::oneshot;

use crate::agents::{AgentOpenPatch, LaunchWrap};
use crate::plugins::PluginRuntimeService;
use crate::plugins::process::{PluginExitStatus, PluginProcessHandle};

/// Default bounded timeout for blocking `before` and blocking `after` hooks.
pub const DEFAULT_BLOCKING_HOOK_TIMEOUT: Duration = Duration::from_secs(10);

/// Default bounded timeout for detached fire-and-forget hooks.
pub const DEFAULT_FIRE_AND_FORGET_HOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// Stable error code when two hooks (or a provider base wrap and a hook) return differing wraps.
pub const ERR_LAUNCH_WRAP_CONFLICT: &str = "launch_wrap_conflict";

/// Stable error code when a `launchWrap` is requested for a provider lacking `session.launch_wrap`.
pub const ERR_LAUNCH_WRAP_UNSUPPORTED: &str = "launch_wrap_unsupported";

/// Stable error code when a hook returns an invalid (relative, empty, NUL, or shell) `launchWrap`.
pub const ERR_INVALID_LAUNCH_WRAP: &str = "invalid_launch_wrap";

/// Stable error code when a blocking hook exceeds its bounded timeout.
pub const ERR_HOOK_TIMEOUT: &str = "hook_timeout";

/// Stable error code when IPC dispatch to a plugin hook fails.
pub const ERR_HOOK_IPC_ERROR: &str = "hook_ipc_error";

/// Structured recoverable error returned by blocking lifecycle hooks or `launchWrap` validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{code}: {message}")]
pub struct PluginHookError {
    /// Stable machine-readable error code.
    pub code: String,
    /// Human-readable diagnostic message.
    pub message: String,
    /// Hook name that produced the error, when known.
    pub hook: Option<PluginHookName>,
    /// Plugin ID that produced the error, when known.
    pub plugin_id: Option<String>,
}

impl PluginHookError {
    /// Constructs a new hook error without tying it to a specific plugin.
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        hook: Option<PluginHookName>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hook,
            plugin_id: None,
        }
    }

    /// Constructs a new hook error attributed to one plugin instance.
    pub fn from_plugin(
        plugin_id: impl Into<String>,
        hook: PluginHookName,
        code: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            hook: Some(hook),
            plugin_id: Some(plugin_id.into()),
        }
    }

    /// Returns the stable error code string.
    pub fn code(&self) -> &str {
        &self.code
    }
}

/// Aggregated result from invoking a blocking hook (such as `workspace.archive.before`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HookOutcome {
    /// Non-fatal warnings returned by plugins (e.g. `workspace.archive.before`).
    pub warnings: Vec<String>,
    /// Single-valued validated `launchWrap` resolved across all hooks in the launch cycle.
    pub wrap: Option<LaunchWrap>,
    /// Merged `agent.open.before` patch contributions (`env`, `tools`, `mcpServers`, `appendSystemPrompt`).
    pub open_patch: AgentOpenPatch,
    /// Merged generic `patch` object for hooks like `agent.message.before` / `agent.permission.before`.
    pub patch: Option<Value>,
}

/// Plugin-provided `AgentTool` resolved for an agent session (with owning plugin ID when known).
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPluginAgentTool {
    /// Owning plugin identifier (`None` when injected solely as an anonymous `open_patch` descriptor).
    pub plugin_id: Option<String>,
    /// Validated tool descriptor (`name`, `title`, `description`, `inputSchema`).
    pub descriptor: AgentToolDescriptor,
}

/// Single-value fail-closed accumulator for `launchWrap` within one launch cycle.
#[derive(Debug, Clone, Default)]
pub struct LaunchWrapAccumulator {
    current: Option<(String, LaunchWrap)>,
}

impl LaunchWrapAccumulator {
    /// Creates an empty accumulator.
    pub fn new() -> Self {
        Self { current: None }
    }

    /// Seeds the accumulator with an existing base wrapper (for example `provider.launch_wrap()`).
    ///
    /// Existing provider wrappers are compared for exact equality if any plugin hook later
    /// returns a wrapper, failing closed with `launch_wrap_conflict` on mismatch.
    pub fn with_base(base: Option<LaunchWrap>) -> Self {
        Self {
            current: base.map(|w| ("provider".to_owned(), w)),
        }
    }

    /// Records a `launchWrap` proposed by `plugin_id` for `hook`.
    ///
    /// Rules enforced fail-closed:
    /// 1. Only `agent.open.before`, `terminal.create.before`, and `command.run.before` may emit a wrap.
    /// 2. `wrap.program` must be an absolute POSIX, Windows drive, or Windows UNC path with no NUL
    ///    bytes, newlines, or shell command operators; no arg may contain NUL.
    /// 3. At most one distinct wrap value is permitted per launch cycle: subsequent hooks must
    ///    either omit `wrap` or return the exact same `(program, args)`.
    pub fn apply(
        &mut self,
        plugin_id: &str,
        hook: PluginHookName,
        proposed: Option<SdkLaunchWrap>,
    ) -> Result<(), PluginHookError> {
        let Some(sdk_wrap) = proposed else {
            return Ok(());
        };
        if !hook.supports_launch_wrap() {
            return Err(PluginHookError::from_plugin(
                plugin_id,
                hook,
                ERR_INVALID_LAUNCH_WRAP,
                format!(
                    "hook '{}' is not permitted to return a launchWrap",
                    hook.wire_name()
                ),
            ));
        }
        validate_sdk_launch_wrap(&sdk_wrap).map_err(|msg| {
            PluginHookError::from_plugin(plugin_id, hook, ERR_INVALID_LAUNCH_WRAP, msg)
        })?;
        let next = LaunchWrap {
            program: sdk_wrap.program,
            args: sdk_wrap.args,
            env: BTreeMap::new(),
        };
        match &self.current {
            None => {
                self.current = Some((plugin_id.to_owned(), next));
                Ok(())
            }
            Some((owner, existing)) => {
                if existing.program == next.program && existing.args == next.args {
                    Ok(())
                } else {
                    Err(PluginHookError::from_plugin(
                        plugin_id,
                        hook,
                        ERR_LAUNCH_WRAP_CONFLICT,
                        format!(
                            "conflicting launchWrap on '{}': plugin '{plugin_id}' proposed ({:?}, {:?}), but '{owner}' already set ({:?}, {:?})",
                            hook.wire_name(),
                            next.program,
                            next.args,
                            existing.program,
                            existing.args
                        ),
                    ))
                }
            }
        }
    }

    /// Consumes the accumulator and returns the resolved wrapper, if any.
    pub fn into_wrap(self) -> Option<LaunchWrap> {
        self.current.map(|(_, w)| w)
    }
}

/// Validates that a plugin-supplied [`SdkLaunchWrap`] is a safe pure-argv absolute executable.
pub fn validate_sdk_launch_wrap(wrap: &SdkLaunchWrap) -> Result<(), String> {
    if !is_valid_absolute_program_path(&wrap.program) {
        return Err(format!(
            "launchWrap program '{}' must be an absolute path without NUL, newlines, or shell operators",
            wrap.program
        ));
    }
    for (idx, arg) in wrap.args.iter().enumerate() {
        if arg.contains('\0') {
            return Err(format!("launchWrap args[{idx}] contains a NUL byte"));
        }
    }
    Ok(())
}

/// Returns `true` when `program` is a syntactically valid absolute POSIX, Windows drive, or
/// Windows UNC executable path free of NUL bytes, newlines, surrounding whitespace, and shell
/// command operators.
pub fn is_valid_absolute_program_path(program: &str) -> bool {
    if program.is_empty() {
        return false;
    }
    if program != program.trim() {
        return false;
    }
    if program.contains('\0') || program.contains('\r') || program.contains('\n') {
        return false;
    }
    if contains_shell_operator(program) {
        return false;
    }

    // POSIX absolute path: `/foo` (must have something after `/`).
    if let Some(rest) = program.strip_prefix('/') {
        if rest.is_empty() || rest.starts_with('/') {
            // Reject bare `/` and ambiguous `//...` POSIX prefix unless it's a valid UNC path below.
            return is_valid_unc_path(program, '/');
        }
        return true;
    }

    // Windows drive-letter absolute path: `C:\foo` or `C:/foo`.
    let bytes = program.as_bytes();
    if bytes.len() >= 4
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return !program[3..].trim().is_empty();
    }

    // Windows UNC / verbatim path: `\\server\share\...` or `\\?\C:\...`.
    if program.starts_with("\\\\") {
        if let Some(verbatim) = program.strip_prefix("\\\\?\\") {
            return is_valid_absolute_program_path(verbatim);
        }
        return is_valid_unc_path(program, '\\');
    }

    false
}

fn is_valid_unc_path(program: &str, sep: char) -> bool {
    let prefix = if sep == '\\' { "\\\\" } else { "//" };
    let Some(rest) = program.strip_prefix(prefix) else {
        return false;
    };
    let mut parts = rest.split(sep).filter(|s| !s.is_empty());
    let server = parts.next();
    let share = parts.next();
    server.is_some() && share.is_some()
}

fn contains_shell_operator(s: &str) -> bool {
    s.contains("&&")
        || s.contains("||")
        || s.contains(';')
        || s.contains('|')
        || s.contains('`')
        || s.contains("$(")
        || s.contains('>')
        || s.contains('<')
}

/// Fails closed with [`ERR_LAUNCH_WRAP_UNSUPPORTED`] when a wrapper is present for a provider
/// that does not declare `session.launch_wrap`.
pub fn ensure_provider_supports_launch_wrap(
    provider_id: &str,
    supports_launch_wrap: bool,
    wrap: &Option<LaunchWrap>,
) -> Result<(), PluginHookError> {
    if wrap.is_some() && !supports_launch_wrap {
        return Err(PluginHookError::new(
            ERR_LAUNCH_WRAP_UNSUPPORTED,
            format!(
                "provider '{provider_id}' does not declare capability 'session.launch_wrap'; refusing bare launch"
            ),
            Some(PluginHookName::AgentOpenBefore),
        ));
    }
    Ok(())
}

/// Merges a `patch` object from `agent.open.before` into `target` in deterministic plugin order.
pub fn merge_agent_open_patch(
    target: &mut AgentOpenPatch,
    patch: &Value,
    plugin_id: &str,
) -> Result<(), PluginHookError> {
    let Some(obj) = patch.as_object() else {
        return Ok(());
    };
    if let Some(env_val) = obj.get("env") {
        let Some(env_map) = env_val.as_object() else {
            return Err(PluginHookError::from_plugin(
                plugin_id,
                PluginHookName::AgentOpenBefore,
                "invalid_hook_patch",
                "agent.open.before patch.env must be an object",
            ));
        };
        for (k, v) in env_map {
            let Some(s) = v.as_str() else {
                return Err(PluginHookError::from_plugin(
                    plugin_id,
                    PluginHookName::AgentOpenBefore,
                    "invalid_hook_patch",
                    format!("agent.open.before patch.env['{k}'] must be a string"),
                ));
            };
            target.env.insert(k.clone(), s.to_owned());
        }
    }
    if let Some(tools_val) = obj.get("tools") {
        let Some(tools) = tools_val.as_array() else {
            return Err(PluginHookError::from_plugin(
                plugin_id,
                PluginHookName::AgentOpenBefore,
                "invalid_hook_patch",
                "agent.open.before patch.tools must be an array",
            ));
        };
        target.tools.extend(tools.iter().cloned());
    }
    if let Some(mcp_val) = obj.get("mcpServers") {
        if let Some(mcp_map) = mcp_val.as_object() {
            for (name, cfg) in mcp_map {
                target.mcp_servers.insert(name.clone(), cfg.clone());
            }
        } else if let Some(mcp_arr) = mcp_val.as_array() {
            for (idx, item) in mcp_arr.iter().enumerate() {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("{plugin_id}:{idx}"));
                target.mcp_servers.insert(name, item.clone());
            }
        } else {
            return Err(PluginHookError::from_plugin(
                plugin_id,
                PluginHookName::AgentOpenBefore,
                "invalid_hook_patch",
                "agent.open.before patch.mcpServers must be an object or array",
            ));
        }
    }
    if let Some(prompt_val) = obj.get("appendSystemPrompt") {
        let Some(prompt) = prompt_val.as_str() else {
            return Err(PluginHookError::from_plugin(
                plugin_id,
                PluginHookName::AgentOpenBefore,
                "invalid_hook_patch",
                "agent.open.before patch.appendSystemPrompt must be a string",
            ));
        };
        let trimmed = prompt.trim();
        if !trimmed.is_empty() {
            match &mut target.append_system_prompt {
                Some(existing) => {
                    existing.push_str("\n\n");
                    existing.push_str(trimmed);
                }
                None => target.append_system_prompt = Some(trimmed.to_owned()),
            }
        }
    }
    Ok(())
}

type PendingHookWaiter = (
    String,
    u64,
    oneshot::Sender<Result<HookDecision, PluginHookError>>,
);

type PendingToolWaiter = (
    String,
    u64,
    oneshot::Sender<Result<AgentToolResult, PluginHookError>>,
);

/// Dispatcher correlating `HookInvokeRequest` / `HookInvokeResponse` across all running plugin
/// subprocesses and enforcing timing and `launchWrap` fail-closed contracts.
pub struct PluginHookDispatcher {
    runtime: RwLock<Weak<PluginRuntimeService>>,
    next_request_id: AtomicU64,
    pending: Mutex<HashMap<String, PendingHookWaiter>>,
    pending_tool_invokes: Mutex<HashMap<String, PendingToolWaiter>>,
    blocking_timeout: Duration,
    fire_and_forget_timeout: Duration,
}

impl Default for PluginHookDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHookDispatcher {
    /// Creates an unbound dispatcher with production default timeouts.
    pub fn new() -> Self {
        Self {
            runtime: RwLock::new(Weak::new()),
            next_request_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            pending_tool_invokes: Mutex::new(HashMap::new()),
            blocking_timeout: DEFAULT_BLOCKING_HOOK_TIMEOUT,
            fire_and_forget_timeout: DEFAULT_FIRE_AND_FORGET_HOOK_TIMEOUT,
        }
    }

    /// Binds this dispatcher to its owning [`PluginRuntimeService`] using a weak reference.
    pub(crate) fn bind_runtime(&self, runtime: &Arc<PluginRuntimeService>) {
        *self.runtime.write().unwrap_or_else(|e| e.into_inner()) = Arc::downgrade(runtime);
    }

    /// Handles incoming `HookInvokeResponse` (or internal `agent_tool` `RpcInvokeResponse`)
    /// frames from a plugin subprocess.
    ///
    /// Returns `true` when the message was consumed by this dispatcher.
    pub fn handle_control_message(
        &self,
        plugin_id: &str,
        instance_id: u64,
        msg: &IpcControlMessage,
    ) -> bool {
        match msg {
            IpcControlMessage::HookInvokeResponse {
                request_id,
                decision,
                error,
            } => {
                let waiter = {
                    let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some((owner_plugin, owner_instance, _)) = guard.get(request_id)
                        && owner_plugin == plugin_id
                        && *owner_instance == instance_id
                    {
                        guard.remove(request_id)
                    } else {
                        None
                    }
                };
                if let Some((_, _, tx)) = waiter {
                    let outcome = if let Some(sdk_err) = error {
                        Err(PluginHookError::new(
                            sdk_err.code.clone(),
                            sdk_err.message.clone(),
                            None,
                        ))
                    } else {
                        Ok(decision.clone())
                    };
                    let _ = tx.send(outcome);
                }
                true
            }
            IpcControlMessage::RpcInvokeResponse {
                request_id,
                result,
                error,
                ..
            } => {
                let waiter = {
                    let mut guard = self
                        .pending_tool_invokes
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Some((owner_plugin, owner_instance, _)) = guard.get(request_id)
                        && owner_plugin == plugin_id
                        && *owner_instance == instance_id
                    {
                        guard.remove(request_id)
                    } else {
                        None
                    }
                };
                let Some((_, _, tx)) = waiter else {
                    return false;
                };
                let outcome = if let Some(sdk_err) = error {
                    Err(PluginHookError::new(
                        sdk_err.code.clone(),
                        sdk_err.message.clone(),
                        None,
                    ))
                } else {
                    match result.clone() {
                        Some(val) => serde_json::from_value::<AgentToolResult>(val).map_err(|e| {
                            PluginHookError::new(
                                ERR_HOOK_IPC_ERROR,
                                format!("invalid agent tool response payload: {e}"),
                                None,
                            )
                        }),
                        None => Ok(AgentToolResult::default()),
                    }
                };
                let _ = tx.send(outcome);
                true
            }
            _ => false,
        }
    }

    /// Fails any in-flight hook or `AgentTool` requests owned by a stopped or crashed plugin instance.
    pub fn handle_plugin_stopped(
        &self,
        plugin_id: &str,
        instance_id: u64,
        status: &PluginExitStatus,
    ) {
        let drained: Vec<oneshot::Sender<Result<HookDecision, PluginHookError>>> = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (pid, iid, _))| pid == plugin_id && *iid == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|(_, _, tx)| tx))
                .collect()
        };
        for tx in drained {
            let _ = tx.send(Err(PluginHookError::new(
                ERR_HOOK_IPC_ERROR,
                format!(
                    "plugin '{plugin_id}' stopped during hook invocation: {}",
                    status.detail
                ),
                None,
            )));
        }

        let drained_tools: Vec<oneshot::Sender<Result<AgentToolResult, PluginHookError>>> = {
            let mut guard = self
                .pending_tool_invokes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .iter()
                .filter(|(_, (pid, iid, _))| pid == plugin_id && *iid == instance_id)
                .map(|(k, _)| k.clone())
                .collect();
            keys.into_iter()
                .filter_map(|k| guard.remove(&k).map(|(_, _, tx)| tx))
                .collect()
        };
        for tx in drained_tools {
            let _ = tx.send(Err(PluginHookError::new(
                ERR_HOOK_IPC_ERROR,
                format!(
                    "plugin '{plugin_id}' stopped during agent tool invocation: {}",
                    status.detail
                ),
                None,
            )));
        }
    }

    /// Lists all valid `AgentToolDescriptor`s declared in `PluginRegistration.agent_tools`
    /// across currently running plugins, ordered deterministically by plugin ID.
    pub fn list_registered_agent_tools(&self) -> Vec<(String, AgentToolDescriptor)> {
        let Some(runtime) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for handle in runtime.list_running_handles() {
            for tool in &handle.registration.agent_tools {
                if is_valid_agent_tool_name(&tool.name) {
                    out.push((handle.plugin_id.clone(), tool.clone()));
                }
            }
        }
        out
    }

    /// Merges globally registered `PluginRegistration.agent_tools` with per-session
    /// `agent.open.before` `open_patch.tools` into a deduplicated list of resolved tools.
    pub fn resolve_open_agent_tools(
        &self,
        patched_tools: &[Value],
    ) -> Result<Vec<ResolvedPluginAgentTool>, PluginHookError> {
        let registered = self.list_registered_agent_tools();
        let mut by_name: BTreeMap<String, ResolvedPluginAgentTool> = BTreeMap::new();

        for (plugin_id, desc) in registered {
            by_name
                .entry(desc.name.clone())
                .or_insert_with(|| ResolvedPluginAgentTool {
                    plugin_id: Some(plugin_id),
                    descriptor: desc,
                });
        }

        for raw in patched_tools {
            let Some(obj) = raw.as_object() else {
                return Err(PluginHookError::new(
                    "invalid_hook_patch",
                    "agent.open.before patch.tools entries must be objects",
                    Some(PluginHookName::AgentOpenBefore),
                ));
            };
            let Some(name) = obj.get("name").and_then(Value::as_str).map(str::trim) else {
                return Err(PluginHookError::new(
                    "invalid_hook_patch",
                    "agent.open.before patch.tools entry is missing 'name'",
                    Some(PluginHookName::AgentOpenBefore),
                ));
            };
            if !is_valid_agent_tool_name(name) {
                return Err(PluginHookError::new(
                    "invalid_agent_tool_name",
                    format!("invalid plugin agent tool name '{name}'"),
                    Some(PluginHookName::AgentOpenBefore),
                ));
            }
            let explicit_plugin = obj
                .get("pluginId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let title = obj
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let input_schema = obj
                .get("inputSchema")
                .or_else(|| obj.get("input_schema"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let matched_plugin = explicit_plugin.or_else(|| {
                by_name
                    .get(name)
                    .and_then(|existing| existing.plugin_id.clone())
            });
            by_name.insert(
                name.to_owned(),
                ResolvedPluginAgentTool {
                    plugin_id: matched_plugin,
                    descriptor: AgentToolDescriptor {
                        name: name.to_owned(),
                        title,
                        description,
                        input_schema,
                    },
                },
            );
        }

        Ok(by_name.into_values().collect())
    }

    /// Invokes a plugin-provided `AgentTool` via the reserved `__lyrel.agent_tool.<name>` RPC.
    pub async fn invoke_agent_tool(
        &self,
        plugin_id: Option<&str>,
        agent_id: &str,
        tool_name: &str,
        input: Value,
    ) -> Result<AgentToolResult, PluginHookError> {
        if !is_valid_agent_tool_name(tool_name) {
            return Err(PluginHookError::new(
                "invalid_agent_tool_name",
                format!("invalid agent tool name '{tool_name}'"),
                None,
            ));
        }
        let Some(runtime) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return Err(PluginHookError::new(
                ERR_HOOK_IPC_ERROR,
                "plugin runtime is not attached",
                None,
            ));
        };

        let target_handle = if let Some(pid) = plugin_id {
            runtime.get_running_handle(pid)
        } else {
            let handles = runtime.list_running_handles();
            handles
                .iter()
                .find(|h| {
                    h.registration
                        .agent_tools
                        .iter()
                        .any(|t| t.name == tool_name)
                })
                .cloned()
                .or_else(|| {
                    handles.into_iter().find(|h| {
                        h.registration
                            .hooks
                            .contains(&PluginHookName::AgentOpenBefore)
                    })
                })
        };

        let Some(handle) = target_handle else {
            return Err(PluginHookError::new(
                "agent_tool_unavailable",
                format!("no running plugin provides agent tool '{tool_name}'"),
                None,
            ));
        };

        let req_id = format!(
            "agent_tool_{}",
            self.next_request_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self
                .pending_tool_invokes
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(
                req_id.clone(),
                (handle.plugin_id.clone(), handle.instance_id, tx),
            );
        }

        let send_res = handle
            .send_control(IpcControlMessage::RpcInvokeRequest {
                request_id: req_id.clone(),
                method: format!("{AGENT_TOOL_RPC_PREFIX}{tool_name}"),
                input: Some(input),
                caller: RpcCaller {
                    account_id: format!("agent:{agent_id}"),
                    client_id: Some(agent_id.to_owned()),
                    is_local: true,
                },
            })
            .await;

        if let Err(err) = send_res {
            self.pending_tool_invokes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(PluginHookError::new(ERR_HOOK_IPC_ERROR, err, None));
        }

        match tokio::time::timeout(self.blocking_timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(PluginHookError::new(
                ERR_HOOK_IPC_ERROR,
                format!(
                    "plugin '{}' dropped agent tool response channel",
                    handle.plugin_id
                ),
                None,
            )),
            Err(_) => {
                self.pending_tool_invokes
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(PluginHookError::new(
                    ERR_HOOK_TIMEOUT,
                    format!(
                        "plugin '{}' timed out executing agent tool '{tool_name}'",
                        handle.plugin_id
                    ),
                    None,
                ))
            }
        }
    }

    /// Returns all currently running plugins subscribed to `hook` in deterministic plugin-ID order.
    fn subscribers(&self, hook: PluginHookName) -> Vec<Arc<PluginProcessHandle>> {
        let Some(runtime) = self
            .runtime
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .upgrade()
        else {
            return Vec::new();
        };
        runtime
            .list_running_handles()
            .into_iter()
            .filter(|h| h.registration.hooks.contains(&hook))
            .collect()
    }

    /// Dispatches a blocking `before` or blocking `after` hook sequentially to all subscribed plugins.
    pub async fn run_blocking(
        &self,
        hook: PluginHookName,
        payload: Value,
        base_wrap: Option<LaunchWrap>,
    ) -> Result<HookOutcome, PluginHookError> {
        let subscribers = self.subscribers(hook);
        let mut wrap_acc = LaunchWrapAccumulator::with_base(base_wrap);
        let mut outcome = HookOutcome::default();

        for handle in subscribers {
            let decision = self
                .invoke_one(&handle, hook, payload.clone(), self.blocking_timeout)
                .await?;
            match decision {
                HookDecision::Continue => {}
                HookDecision::Block { code, message } => {
                    return Err(PluginHookError::from_plugin(
                        &handle.plugin_id,
                        hook,
                        code,
                        message,
                    ));
                }
                HookDecision::Modify {
                    patch,
                    warnings,
                    wrap,
                } => {
                    outcome.warnings.extend(warnings);
                    wrap_acc.apply(&handle.plugin_id, hook, wrap)?;
                    if hook == PluginHookName::AgentOpenBefore
                        && let Some(ref p) = patch
                    {
                        merge_agent_open_patch(&mut outcome.open_patch, p, &handle.plugin_id)?;
                    } else if hook == PluginHookName::CommandRunBefore
                        && let Some(ref p) = patch
                        && let Some(env_map) = p.get("env").and_then(Value::as_object)
                    {
                        for (k, v) in env_map {
                            if let Some(s) = v.as_str() {
                                outcome.open_patch.env.insert(k.clone(), s.to_owned());
                            }
                        }
                    } else if hook == PluginHookName::TerminalCreateBefore
                        && let Some(ref p) = patch
                        && let Some(env_map) = p.get("env").and_then(Value::as_object)
                    {
                        for (k, v) in env_map {
                            if let Some(s) = v.as_str() {
                                outcome.open_patch.env.insert(k.clone(), s.to_owned());
                            }
                        }
                    } else if let Some(ref p) = patch {
                        match (&mut outcome.patch, p.as_object()) {
                            (Some(Value::Object(dst)), Some(src)) => {
                                for (k, v) in src {
                                    dst.insert(k.clone(), v.clone());
                                }
                            }
                            _ => {
                                outcome.patch = Some(p.clone());
                            }
                        }
                    }
                }
            }
        }

        outcome.wrap = wrap_acc.into_wrap();
        Ok(outcome)
    }

    /// Dispatches a fire-and-forget lifecycle hook detached with bounded timeout.
    ///
    /// Slow, failing, or crashing plugins are logged (redacted) and never block or fail the caller.
    pub fn emit_fire_and_forget(self: &Arc<Self>, hook: PluginHookName, payload: Value) {
        debug_assert_eq!(hook.timing(), PluginHookTiming::FireAndForget);
        let subscribers = self.subscribers(hook);
        if subscribers.is_empty() {
            return;
        }
        let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let this = Arc::clone(self);
        let timeout = self.fire_and_forget_timeout;
        rt_handle.spawn(async move {
            for handle in subscribers {
                let res = this
                    .invoke_one(&handle, hook, payload.clone(), timeout)
                    .await;
                if let Err(err) = res
                    && let Some(runtime) = this
                        .runtime
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .upgrade()
                {
                    runtime.logs().append_entry(
                        runtime.lyrel_home(),
                        &handle.plugin_id,
                        PluginLogLevel::Warn,
                        &format!(
                            "fire-and-forget hook '{}' failed (ignored): {}",
                            hook.wire_name(),
                            err.message
                        ),
                        Some(json!({ "hook": hook.wire_name(), "code": err.code })),
                    );
                }
            }
        });
    }

    async fn invoke_one(
        &self,
        handle: &Arc<PluginProcessHandle>,
        hook: PluginHookName,
        payload: Value,
        timeout: Duration,
    ) -> Result<HookDecision, PluginHookError> {
        let req_id = format!(
            "hook_{}",
            self.next_request_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.insert(
                req_id.clone(),
                (handle.plugin_id.clone(), handle.instance_id, tx),
            );
        }

        let send_res = handle
            .send_control(IpcControlMessage::HookInvokeRequest {
                request_id: req_id.clone(),
                hook,
                payload,
            })
            .await;
        if let Err(err) = send_res {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(PluginHookError::from_plugin(
                &handle.plugin_id,
                hook,
                ERR_HOOK_IPC_ERROR,
                err,
            ));
        }

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(decision))) => Ok(decision),
            Ok(Ok(Err(mut err))) => {
                err.hook = Some(hook);
                err.plugin_id = Some(handle.plugin_id.clone());
                Err(err)
            }
            Ok(Err(_)) => Err(PluginHookError::from_plugin(
                &handle.plugin_id,
                hook,
                ERR_HOOK_IPC_ERROR,
                format!(
                    "plugin '{}' dropped hook response channel",
                    handle.plugin_id
                ),
            )),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(PluginHookError::from_plugin(
                    &handle.plugin_id,
                    hook,
                    ERR_HOOK_TIMEOUT,
                    format!(
                        "plugin '{}' timed out handling hook '{}' after {}ms",
                        handle.plugin_id,
                        hook.wire_name(),
                        timeout.as_millis()
                    ),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_27_hooks_have_unique_wire_names_and_exact_timing_counts() {
        let mut names = HashSet::new();
        let mut before = 0usize;
        let mut blocking_after = 0usize;
        let mut fire_and_forget = 0usize;
        for hook in PluginHookName::ALL {
            assert!(
                names.insert(hook.wire_name()),
                "duplicate hook wire name: {}",
                hook.wire_name()
            );
            match hook.timing() {
                PluginHookTiming::BlockingBefore => before += 1,
                PluginHookTiming::BlockingAfter => blocking_after += 1,
                PluginHookTiming::FireAndForget => fire_and_forget += 1,
            }
        }
        assert_eq!(names.len(), 27);
        assert_eq!(before, 12);
        assert_eq!(blocking_after, 1);
        assert_eq!(fire_and_forget, 14);
    }

    #[test]
    fn validates_absolute_posix_windows_and_unc_paths() {
        assert!(is_valid_absolute_program_path("/usr/bin/env"));
        assert!(is_valid_absolute_program_path("/Applications/My Wrap/wrap"));
        assert!(is_valid_absolute_program_path(r"C:\Tools\wrap.exe"));
        assert!(is_valid_absolute_program_path("C:/Tools/wrap.exe"));
        assert!(is_valid_absolute_program_path(r"\\server\share\wrap.exe"));
        assert!(is_valid_absolute_program_path(r"\\?\C:\Tools\wrap.exe"));

        assert!(!is_valid_absolute_program_path(""));
        assert!(!is_valid_absolute_program_path("wrap"));
        assert!(!is_valid_absolute_program_path("./wrap"));
        assert!(!is_valid_absolute_program_path("bin/wrap"));
        assert!(!is_valid_absolute_program_path("/"));
        assert!(!is_valid_absolute_program_path(" /usr/bin/env"));
        assert!(!is_valid_absolute_program_path("/usr/bin/env\0bad"));
        assert!(!is_valid_absolute_program_path("/usr/bin/env\nbad"));
        assert!(!is_valid_absolute_program_path("/bin/sh && echo hi"));
        assert!(!is_valid_absolute_program_path("/usr/bin/env;whoami"));
        assert!(!is_valid_absolute_program_path("/usr/bin/env | cat"));
        assert!(!is_valid_absolute_program_path("/usr/bin/$(id)"));
        assert!(!is_valid_absolute_program_path(r"C:\"));
        assert!(!is_valid_absolute_program_path(r"\\server"));
    }

    #[test]
    fn launch_wrap_accumulator_enforces_single_value_and_fail_closed_conflict() {
        let mut acc = LaunchWrapAccumulator::new();
        acc.apply("p1", PluginHookName::AgentOpenBefore, None)
            .unwrap();
        let w = SdkLaunchWrap {
            program: "/usr/bin/sandbox".to_owned(),
            args: vec!["--strict".to_owned()],
        };
        acc.apply("p1", PluginHookName::AgentOpenBefore, Some(w.clone()))
            .unwrap();
        // Omit is allowed
        acc.apply("p2", PluginHookName::AgentOpenBefore, None)
            .unwrap();
        // Identical wrap is allowed
        acc.apply("p3", PluginHookName::AgentOpenBefore, Some(w))
            .unwrap();
        // Different args fail closed
        let err = acc
            .apply(
                "p4",
                PluginHookName::AgentOpenBefore,
                Some(SdkLaunchWrap {
                    program: "/usr/bin/sandbox".to_owned(),
                    args: vec!["--relaxed".to_owned()],
                }),
            )
            .unwrap_err();
        assert_eq!(err.code(), ERR_LAUNCH_WRAP_CONFLICT);
    }

    #[test]
    fn launch_wrap_rejects_nul_args_and_non_wrap_hooks() {
        let mut acc = LaunchWrapAccumulator::new();
        let err = acc
            .apply(
                "p1",
                PluginHookName::AgentOpenBefore,
                Some(SdkLaunchWrap {
                    program: "/usr/bin/sandbox".to_owned(),
                    args: vec!["ok".to_owned(), "bad\0arg".to_owned()],
                }),
            )
            .unwrap_err();
        assert_eq!(err.code(), ERR_INVALID_LAUNCH_WRAP);

        let err = acc
            .apply(
                "p1",
                PluginHookName::AgentCreateBefore,
                Some(SdkLaunchWrap {
                    program: "/usr/bin/sandbox".to_owned(),
                    args: Vec::new(),
                }),
            )
            .unwrap_err();
        assert_eq!(err.code(), ERR_INVALID_LAUNCH_WRAP);
    }

    #[test]
    fn provider_without_launch_wrap_capability_fails_closed() {
        let wrap = Some(LaunchWrap {
            program: "/usr/bin/sandbox".to_owned(),
            args: Vec::new(),
            env: BTreeMap::new(),
        });
        let err = ensure_provider_supports_launch_wrap("mock", false, &wrap).unwrap_err();
        assert_eq!(err.code(), ERR_LAUNCH_WRAP_UNSUPPORTED);
        assert!(ensure_provider_supports_launch_wrap("claude", true, &wrap).is_ok());
        assert!(ensure_provider_supports_launch_wrap("mock", false, &None).is_ok());
    }

    #[test]
    fn merges_agent_open_before_contributions_in_order() {
        let mut patch = AgentOpenPatch::default();
        merge_agent_open_patch(
            &mut patch,
            &json!({
                "env": { "A": "1", "B": "from-p1" },
                "tools": [{ "name": "t1" }],
                "mcpServers": { "s1": { "url": "http://127.0.0.1:1" } },
                "appendSystemPrompt": "First line."
            }),
            "p1",
        )
        .unwrap();
        merge_agent_open_patch(
            &mut patch,
            &json!({
                "env": { "B": "from-p2", "C": "3" },
                "tools": [{ "name": "t2" }],
                "mcpServers": [{ "name": "s2", "url": "http://127.0.0.1:2" }],
                "appendSystemPrompt": "Second line."
            }),
            "p2",
        )
        .unwrap();

        assert_eq!(patch.env.get("A").map(String::as_str), Some("1"));
        assert_eq!(patch.env.get("B").map(String::as_str), Some("from-p2"));
        assert_eq!(patch.env.get("C").map(String::as_str), Some("3"));
        assert_eq!(patch.tools.len(), 2);
        assert_eq!(patch.mcp_servers.len(), 2);
        assert!(patch.mcp_servers.contains_key("s1"));
        assert!(patch.mcp_servers.contains_key("s2"));
        assert_eq!(
            patch.append_system_prompt.as_deref(),
            Some("First line.\n\nSecond line.")
        );
    }
}
