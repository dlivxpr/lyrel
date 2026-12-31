//! Pure-Rust **Pi** provider adapter driving `pi --mode rpc` over shared [`JsonlRpcProcess`].
//!
//! Features:
//! - Zero Node.js host dependency (talks directly to `pi --mode rpc` stdio JSONL).
//! - Extension adapter registry covering **11** Pi extensions.
//! - System prompt injection via generated extension `before_agent_start` hook.
//! - Automatic `builtin:mcp` and `pi-mcp-adapter` detection via `get_commands`.
//! - `extension_ui_request` <-> `extension_ui_response` permission/question mapping.
//! - Interrupt ordering: sends `clear_queue` strictly **before** `abort`.
//! - Automatic disk persistence for image attachments targeting text-only models, replacing
//!   inline binary payloads with `[Image available at: <path>]`.
//! - JSONL session history import.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify, broadcast};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, AgentThinkingOption, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, OutOfBandCommandResult,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, QuestionOption, QuestionPromptStep, RewindResult,
    RewindScope, SteerOptions, SteerResult, TaskTrackItem, ToolCallDetail,
    resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::omp::merge_session_custom_env_and_args;
use crate::providers::jsonl_rpc::{
    DEFAULT_CONTROL_TIMEOUT, DEFAULT_FORCE_SHUTDOWN_TIMEOUT, DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcError, JsonlRpcEvent, JsonlRpcProcess,
    LedgerRegistration,
};

/// Canonical provider identifier for Pi.
pub const PI_PROVIDER_ID: &str = "pi";

/// Default CLI executable name for Pi.
pub const PI_DEFAULT_COMMAND: &str = "pi";

/// Number of canonical Pi extensions registered in [`PiExtensionRegistry::default_registry`].
pub const PI_EXTENSION_ADAPTER_COUNT: usize = 11;

/// Configuration for [`PiProvider`].
#[derive(Clone)]
pub struct PiConfig {
    /// Executable path or command name (`shell: false`).
    pub command: String,
    /// Additional CLI flags appended after `--mode rpc`.
    pub extra_args: Vec<String>,
    /// Extra environment variables passed to spawned `pi` processes.
    pub env: BTreeMap<String, String>,
    /// Control-plane timeout (`30s`–`60s` recommended; long turns have NO timeout).
    pub control_timeout: Duration,
    /// Graceful shutdown timeout before force escalation.
    pub graceful_shutdown_timeout: Duration,
    /// Force shutdown timeout after escalation.
    pub force_shutdown_timeout: Duration,
    /// Graceful signal scope for spawned `pi` processes.
    pub graceful_signal_scope: GracefulSignalScope,
    /// Directory storing generated `before_agent_start` system-prompt extensions.
    pub extensions_dir: Option<PathBuf>,
    /// Directory storing persisted images for text-only models.
    pub images_dir: Option<PathBuf>,
    /// Optional managed helper process ledger.
    pub ledger: Option<Arc<ManagedProcessLedger>>,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
    /// Optional custom extension adapter registry.
    pub extension_registry: PiExtensionRegistry,
}

impl Default for PiConfig {
    fn default() -> Self {
        Self {
            command: PI_DEFAULT_COMMAND.to_owned(),
            extra_args: Vec::new(),
            env: BTreeMap::new(),
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            graceful_shutdown_timeout: DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
            force_shutdown_timeout: DEFAULT_FORCE_SHUTDOWN_TIMEOUT,
            graceful_signal_scope: GracefulSignalScope::ProcessGroup,
            extensions_dir: None,
            images_dir: None,
            ledger: None,
            launch_wrap: None,
            extension_registry: PiExtensionRegistry::default_registry(),
        }
    }
}

/// Command entry returned by Pi's `get_commands` RPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiCommandInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

/// Detected MCP integration strategy advertised by `get_commands`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiMcpKind {
    /// Built-in `builtin:mcp` support detected.
    BuiltinMcp,
    /// External `pi-mcp-adapter` extension detected.
    PiMcpAdapter,
    /// Neither MCP integration detected.
    None,
}

/// Outcome of probing `get_commands` through [`PiExtensionRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiMcpDetection {
    pub mcp_kind: PiMcpKind,
    pub detected_extensions: Vec<String>,
    pub has_builtin_mcp: bool,
    pub has_pi_mcp_adapter: bool,
}

/// Functional category of a Pi extension adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PiExtensionCategory {
    SystemPrompt,
    Mcp,
    UiBridge,
    ToolNormalization,
    Delegation,
    Lifecycle,
}

/// Descriptor and normalization contract for one Pi extension adapter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiExtensionAdapter {
    pub id: String,
    pub display_name: String,
    pub category: PiExtensionCategory,
    pub description: String,
    pub command_markers: Vec<String>,
    pub event_types: Vec<String>,
    pub tool_names: Vec<String>,
}

impl PiExtensionAdapter {
    /// Returns `true` if `cmd` indicates this extension is loaded in the Pi runtime.
    pub fn matches_command(&self, cmd: &PiCommandInfo) -> bool {
        let name = cmd.name.to_ascii_lowercase();
        let source = cmd
            .source
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let ext = cmd
            .extension
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let id = self.id.to_ascii_lowercase();
        if source == id || ext == id || name == id {
            return true;
        }
        self.command_markers.iter().any(|marker| {
            let m = marker.to_ascii_lowercase();
            name == m
                || name.starts_with(&format!("{m}:"))
                || source.contains(&m)
                || ext.contains(&m)
        })
    }

    /// Normalizes a Pi tool invocation handled by this adapter into [`ToolCallDetail`].
    pub fn normalize_tool_call(&self, tool_name: &str, input: &Value) -> ToolCallDetail {
        let lower = tool_name.to_ascii_lowercase();
        match self.id.as_str() {
            "file-tools" => {
                let path =
                    string_field(input, &["path", "file_path", "filePath"]).unwrap_or_default();
                if lower.contains("write") || lower.contains("create") {
                    ToolCallDetail::Write {
                        path,
                        content: string_field(input, &["content", "text"]),
                    }
                } else if lower.contains("edit") || lower.contains("patch") {
                    ToolCallDetail::Edit {
                        path,
                        diff: string_field(input, &["diff", "patch", "newText"]),
                    }
                } else {
                    ToolCallDetail::Read {
                        path,
                        content: None,
                    }
                }
            }
            "shell-tools" => ToolCallDetail::Shell {
                command: string_field(input, &["command", "cmd"]).unwrap_or_default(),
                output: string_field(input, &["output", "stdout"]),
                exit_code: input
                    .get("exitCode")
                    .or_else(|| input.get("exit_code"))
                    .and_then(Value::as_i64)
                    .map(|v| v as i32),
            },
            "search-tools" => ToolCallDetail::Search {
                query: string_field(input, &["query", "pattern", "glob"]).unwrap_or_default(),
                matches: input
                    .get("matches")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToOwned::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
            },
            "web-tools" => ToolCallDetail::Fetch {
                url: string_field(input, &["url", "uri"]).unwrap_or_default(),
                status: input
                    .get("status")
                    .and_then(Value::as_u64)
                    .map(|v| v as u16),
            },
            "subagent-tools" => ToolCallDetail::Subagent {
                subagent_id: string_field(input, &["subagentId", "childId", "id"])
                    .unwrap_or_else(|| "unknown".to_owned()),
                title: string_field(input, &["title", "description", "task"]),
            },
            _ => ToolCallDetail::Generic {
                data: json!({
                    "adapter": self.id,
                    "tool": tool_name,
                    "input": input,
                }),
            },
        }
    }
}

/// Registry of Pi extension adapters covering all **11** canonical extensions.
#[derive(Debug, Clone)]
pub struct PiExtensionRegistry {
    adapters: Vec<PiExtensionAdapter>,
}

impl Default for PiExtensionRegistry {
    fn default() -> Self {
        Self::default_registry()
    }
}

impl PiExtensionRegistry {
    /// Creates an empty extension registry.
    pub fn empty() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Creates the default registry populated with all 11 canonical Pi extension adapters.
    pub fn default_registry() -> Self {
        Self {
            adapters: vec![
                PiExtensionAdapter {
                    id: "system-prompt".to_owned(),
                    display_name: "System Prompt Hook".to_owned(),
                    category: PiExtensionCategory::SystemPrompt,
                    description: "Injects Lyrel system prompt via generated before_agent_start extension.".to_owned(),
                    command_markers: vec!["system-prompt".to_owned(), "before_agent_start".to_owned()],
                    event_types: vec!["before_agent_start".to_owned()],
                    tool_names: vec![],
                },
                PiExtensionAdapter {
                    id: "builtin:mcp".to_owned(),
                    display_name: "Built-in MCP".to_owned(),
                    category: PiExtensionCategory::Mcp,
                    description: "Detects and bridges Pi's built-in MCP command integration.".to_owned(),
                    command_markers: vec!["builtin:mcp".to_owned(), "mcp:list".to_owned(), "mcp:call".to_owned()],
                    event_types: vec!["mcp_status".to_owned(), "mcp_tool_call".to_owned()],
                    tool_names: vec!["mcp".to_owned()],
                },
                PiExtensionAdapter {
                    id: "pi-mcp-adapter".to_owned(),
                    display_name: "Pi MCP Adapter".to_owned(),
                    category: PiExtensionCategory::Mcp,
                    description: "Detects and bridges external pi-mcp-adapter extension commands.".to_owned(),
                    command_markers: vec!["pi-mcp-adapter".to_owned(), "mcp-adapter".to_owned()],
                    event_types: vec!["mcp_adapter_ready".to_owned()],
                    tool_names: vec!["mcp_call".to_owned(), "mcp_search".to_owned()],
                },
                PiExtensionAdapter {
                    id: "permission-prompt".to_owned(),
                    display_name: "Permission Prompt Bridge".to_owned(),
                    category: PiExtensionCategory::UiBridge,
                    description: "Maps extension_ui_request confirm dialogs to PermissionRequest/Response.".to_owned(),
                    command_markers: vec!["permission".to_owned(), "approve".to_owned()],
                    event_types: vec!["extension_ui_request".to_owned(), "extension_ui_response".to_owned()],
                    tool_names: vec![],
                },
                PiExtensionAdapter {
                    id: "question-prompt".to_owned(),
                    display_name: "Question Prompt Bridge".to_owned(),
                    category: PiExtensionCategory::UiBridge,
                    description: "Maps select/input/editor extension_ui_request dialogs to QuestionPromptStep.".to_owned(),
                    command_markers: vec!["ask".to_owned(), "question".to_owned()],
                    event_types: vec!["extension_ui_request".to_owned(), "extension_ui_response".to_owned()],
                    tool_names: vec!["ask_user".to_owned()],
                },
                PiExtensionAdapter {
                    id: "file-tools".to_owned(),
                    display_name: "File Tools".to_owned(),
                    category: PiExtensionCategory::ToolNormalization,
                    description: "Normalizes read/write/edit/patch tool calls into ToolCallDetail.".to_owned(),
                    command_markers: vec!["read".to_owned(), "write".to_owned(), "edit".to_owned()],
                    event_types: vec!["tool_execution_start".to_owned(), "tool_execution_end".to_owned()],
                    tool_names: vec!["read".to_owned(), "write".to_owned(), "edit".to_owned(), "patch".to_owned()],
                },
                PiExtensionAdapter {
                    id: "shell-tools".to_owned(),
                    display_name: "Shell Tools".to_owned(),
                    category: PiExtensionCategory::ToolNormalization,
                    description: "Normalizes bash/shell execution tool calls and exit codes.".to_owned(),
                    command_markers: vec!["bash".to_owned(), "shell".to_owned()],
                    event_types: vec!["tool_execution_start".to_owned(), "tool_execution_end".to_owned()],
                    tool_names: vec!["bash".to_owned(), "shell".to_owned(), "exec".to_owned()],
                },
                PiExtensionAdapter {
                    id: "search-tools".to_owned(),
                    display_name: "Search Tools".to_owned(),
                    category: PiExtensionCategory::ToolNormalization,
                    description: "Normalizes grep/find/glob search tool invocations.".to_owned(),
                    command_markers: vec!["grep".to_owned(), "find".to_owned(), "glob".to_owned()],
                    event_types: vec!["tool_execution_start".to_owned(), "tool_execution_end".to_owned()],
                    tool_names: vec!["grep".to_owned(), "find".to_owned(), "glob".to_owned(), "ls".to_owned()],
                },
                PiExtensionAdapter {
                    id: "web-tools".to_owned(),
                    display_name: "Web Tools".to_owned(),
                    category: PiExtensionCategory::ToolNormalization,
                    description: "Normalizes web fetch and browse tool calls.".to_owned(),
                    command_markers: vec!["fetch".to_owned(), "web".to_owned(), "browse".to_owned()],
                    event_types: vec!["tool_execution_start".to_owned(), "tool_execution_end".to_owned()],
                    tool_names: vec!["web_fetch".to_owned(), "fetch".to_owned(), "web_search".to_owned()],
                },
                PiExtensionAdapter {
                    id: "subagent-tools".to_owned(),
                    display_name: "Subagent Tools".to_owned(),
                    category: PiExtensionCategory::Delegation,
                    description: "Projects delegated child-agent runs into SubagentTimelineItem events.".to_owned(),
                    command_markers: vec!["subagent".to_owned(), "task".to_owned(), "delegate".to_owned()],
                    event_types: vec!["subagent_start".to_owned(), "subagent_update".to_owned(), "subagent_end".to_owned()],
                    tool_names: vec!["subagent".to_owned(), "task".to_owned()],
                },
                PiExtensionAdapter {
                    id: "tasks-and-compaction".to_owned(),
                    display_name: "Tasks & Compaction".to_owned(),
                    category: PiExtensionCategory::Lifecycle,
                    description: "Normalizes todo checklists and context compaction lifecycle events.".to_owned(),
                    command_markers: vec!["compact".to_owned(), "todo".to_owned(), "tasks".to_owned()],
                    event_types: vec!["auto_compaction_start".to_owned(), "auto_compaction_end".to_owned(), "tasks_updated".to_owned()],
                    tool_names: vec!["todo".to_owned(), "tasks".to_owned()],
                },
            ],
        }
    }

    /// Registers or replaces an extension adapter by ID.
    pub fn register(&mut self, adapter: PiExtensionAdapter) {
        if let Some(pos) = self.adapters.iter().position(|a| a.id == adapter.id) {
            self.adapters[pos] = adapter;
        } else {
            self.adapters.push(adapter);
        }
    }

    /// Looks up an adapter by exact ID.
    pub fn get(&self, id: &str) -> Option<&PiExtensionAdapter> {
        self.adapters.iter().find(|a| a.id == id)
    }

    /// Returns all registered adapters.
    pub fn list(&self) -> &[PiExtensionAdapter] {
        &self.adapters
    }

    /// Number of registered adapters.
    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    /// Whether the registry has zero adapters.
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }

    /// Normalizes a tool invocation using the first adapter declaring `tool_name`.
    pub fn normalize_tool_call(&self, tool_name: &str, input: &Value) -> ToolCallDetail {
        let lower = tool_name.to_ascii_lowercase();
        if let Some(adapter) = self
            .adapters
            .iter()
            .find(|a| a.tool_names.iter().any(|t| t.eq_ignore_ascii_case(&lower)))
        {
            adapter.normalize_tool_call(tool_name, input)
        } else {
            ToolCallDetail::Generic {
                data: json!({ "tool": tool_name, "input": input }),
            }
        }
    }

    /// Detects loaded extensions and MCP integration mode (`builtin:mcp` vs `pi-mcp-adapter`)
    /// from Pi's `get_commands` response.
    pub fn detect_mcp_from_commands(&self, commands: &[PiCommandInfo]) -> PiMcpDetection {
        let mut detected_extensions = Vec::new();
        for adapter in &self.adapters {
            if commands.iter().any(|cmd| adapter.matches_command(cmd)) {
                detected_extensions.push(adapter.id.clone());
            }
        }
        let has_builtin_mcp = detected_extensions.iter().any(|id| id == "builtin:mcp");
        let has_pi_mcp_adapter = detected_extensions.iter().any(|id| id == "pi-mcp-adapter");
        let mcp_kind = if has_builtin_mcp {
            PiMcpKind::BuiltinMcp
        } else if has_pi_mcp_adapter {
            PiMcpKind::PiMcpAdapter
        } else {
            PiMcpKind::None
        };
        PiMcpDetection {
            mcp_kind,
            detected_extensions,
            has_builtin_mcp,
            has_pi_mcp_adapter,
        }
    }
}

/// Generates and atomically writes the ESM `before_agent_start` system-prompt injection extension.
pub fn write_system_prompt_extension(
    base_dir: &Path,
    agent_id: &str,
    system_prompt: &str,
) -> Result<PathBuf, AgentProviderError> {
    let safe_id: String = agent_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let dir = base_dir.join(safe_id);
    ensure_private_dir(&dir).map_err(|err| AgentProviderError::Other {
        code: "pi_extension_write_failed",
        message: format!("failed to create Pi extension dir: {err}"),
    })?;
    let path = dir.join("lyrel-system-prompt.mjs");
    let escaped_prompt =
        serde_json::to_string(system_prompt).map_err(|err| AgentProviderError::Other {
            code: "pi_extension_write_failed",
            message: format!("failed to encode system prompt: {err}"),
        })?;
    let source = format!(
        "// Generated by Lyrel for agent {agent_id}\n\
         const LYREL_SYSTEM_PROMPT = {escaped_prompt};\n\
         export default function lyrelSystemPromptExtension(pi) {{\n\
           pi.on(\"before_agent_start\", async (event) => {{\n\
             const existing = typeof event?.systemPrompt === \"string\" ? event.systemPrompt : \"\";\n\
             const combined = existing ? `${{existing}}\\n\\n${{LYREL_SYSTEM_PROMPT}}` : LYREL_SYSTEM_PROMPT;\n\
             return {{ systemPrompt: combined }};\n\
           }});\n\
         }}\n"
    );
    write_file_atomic(&path, source.as_bytes()).map_err(|err| AgentProviderError::Other {
        code: "pi_extension_write_failed",
        message: format!("failed to write Pi system prompt extension: {err}"),
    })?;
    Ok(path)
}

/// Checks whether a Pi model definition advertises image input capability.
pub fn model_supports_images(model: &AgentModelDefinition) -> bool {
    if let Some(flag) = model
        .metadata
        .get("supportsImages")
        .or_else(|| model.metadata.get("imageInput"))
        .and_then(Value::as_bool)
    {
        return flag;
    }
    if let Some(inputs) = model.metadata.get("input").and_then(Value::as_array) {
        return inputs
            .iter()
            .filter_map(Value::as_str)
            .any(|s| s.eq_ignore_ascii_case("image"));
    }
    false
}

/// Outcome of preparing prompt text and attachments for a Pi model.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedPiPrompt {
    pub message: String,
    pub images: Vec<Value>,
    pub persisted_image_paths: Vec<PathBuf>,
}

/// Prepares prompt attachments for Pi:
/// - If `supports_images == true`, forwards image payloads inline.
/// - If `supports_images == false` (text-only model), persists inline image bytes to `images_dir`
///   and replaces each attachment with `[Image available at: <path>]`.
pub fn prepare_pi_prompt(
    text: &str,
    attachments: &[Value],
    supports_images: bool,
    images_dir: &Path,
) -> Result<PreparedPiPrompt, AgentProviderError> {
    let mut message = text.to_owned();
    let mut images = Vec::new();
    let mut persisted_image_paths = Vec::new();

    for attachment in attachments {
        if !is_image_attachment(attachment) {
            continue;
        }
        if supports_images {
            images.push(attachment.clone());
            continue;
        }

        // Already a file path on disk? Reference it directly without re-encoding.
        if let Some(path_str) = attachment
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            && attachment.get("data").is_none()
            && attachment.get("dataUrl").is_none()
        {
            let marker = format!("[Image available at: {path_str}]");
            append_marker(&mut message, &marker);
            persisted_image_paths.push(PathBuf::from(path_str));
            continue;
        }

        let (bytes, mime_type) = decode_image_attachment(attachment)?;
        let ext = extension_for_mime(&mime_type);
        ensure_private_dir(images_dir).map_err(|err| AgentProviderError::Other {
            code: "pi_image_persist_failed",
            message: format!("failed to create image dir: {err}"),
        })?;
        let file_path = images_dir.join(format!("image-{}.{ext}", Uuid::new_v4()));
        write_file_atomic(&file_path, &bytes).map_err(|err| AgentProviderError::Other {
            code: "pi_image_persist_failed",
            message: format!("failed to persist image attachment: {err}"),
        })?;
        let marker = format!("[Image available at: {}]", file_path.to_string_lossy());
        append_marker(&mut message, &marker);
        persisted_image_paths.push(file_path);
    }

    Ok(PreparedPiPrompt {
        message,
        images,
        persisted_image_paths,
    })
}

/// Imported Pi JSONL session record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PiImportedSession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub entries: Vec<Value>,
}

/// Imports a Pi session history from a JSONL file.
pub fn import_pi_session_jsonl(path: &Path) -> Result<PiImportedSession, AgentProviderError> {
    let raw = std::fs::read_to_string(path).map_err(|err| AgentProviderError::Other {
        code: "pi_history_import_failed",
        message: format!("failed to read Pi JSONL '{}': {err}", path.display()),
    })?;

    let mut session_id = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut cwd = None;
    let mut parent_session = None;
    let mut model = None;
    let mut thinking = None;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut entries = Vec::new();

    for (line_no, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value =
            serde_json::from_str(trimmed).map_err(|err| AgentProviderError::Other {
                code: "pi_history_import_failed",
                message: format!("invalid JSON at {}:{}: {err}", path.display(), line_no + 1),
            })?;
        match val.get("type").and_then(Value::as_str).unwrap_or_default() {
            "session" => {
                if let Some(id) = val.get("id").and_then(Value::as_str) {
                    session_id = id.to_owned();
                }
                if let Some(c) = val.get("cwd").and_then(Value::as_str) {
                    cwd = Some(c.to_owned());
                }
                if let Some(p) = val
                    .get("parentSession")
                    .or_else(|| val.get("parent_session"))
                    .and_then(Value::as_str)
                {
                    parent_session = Some(p.to_owned());
                }
            }
            "model_change" => {
                if let Some(m) = val
                    .get("modelId")
                    .or_else(|| val.get("model"))
                    .and_then(Value::as_str)
                {
                    model = Some(m.to_owned());
                }
            }
            "thinking_level_change" => {
                if let Some(t) = val
                    .get("thinkingLevel")
                    .or_else(|| val.get("thinking"))
                    .and_then(Value::as_str)
                {
                    thinking = Some(t.to_owned());
                }
            }
            "message" => {
                let msg = val.get("message").unwrap_or(&val);
                if let Some(usage) = msg.get("usage") {
                    input_tokens += usage
                        .get("input")
                        .or_else(|| usage.get("inputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    output_tokens += usage
                        .get("output")
                        .or_else(|| usage.get("outputTokens"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                }
                entries.push(val);
            }
            _ => {
                entries.push(val);
            }
        }
    }

    Ok(PiImportedSession {
        session_id,
        cwd,
        parent_session,
        model,
        thinking,
        input_tokens,
        output_tokens,
        entries,
    })
}

/// Pure-Rust **Pi** [`ProviderClient`] driving `pi --mode rpc`.
pub struct PiProvider {
    config: PiConfig,
}

impl PiProvider {
    /// Creates a new Pi provider adapter.
    pub fn new(config: PiConfig) -> Self {
        Self { config }
    }

    /// Returns the active extension adapter registry.
    pub fn extension_registry(&self) -> &PiExtensionRegistry {
        &self.config.extension_registry
    }

    /// Returns Pi's capability flags.
    pub fn pi_capabilities() -> AgentCapabilityFlags {
        AgentCapabilityFlags {
            supports_streaming: true,
            supports_session_persistence: true,
            supports_session_listing: true,
            supports_dynamic_modes: false,
            supports_mcp_servers: true,
            supports_reasoning_stream: true,
            supports_tool_invocations: true,
            supports_rewind_conversation: false,
            supports_rewind_files: false,
            supports_rewind_both: false,
            supports_steer: true,
            per_task_stop_affordance: false,
            supports_launch_wrap: true,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn spawn_rpc(
        &self,
        cwd: Option<&str>,
        session_file: Option<&str>,
        model: Option<&str>,
        extension_path: Option<&Path>,
        launch_wrap: Option<LaunchWrap>,
        agent_id: Option<&str>,
        custom_env: &BTreeMap<String, String>,
        custom_args: &[String],
    ) -> Result<Arc<JsonlRpcProcess>, AgentProviderError> {
        let mut args = vec!["--mode".to_owned(), "rpc".to_owned()];
        if let Some(file) = session_file {
            args.push("--session".to_owned());
            args.push(file.to_owned());
        }
        if let Some(m) = model {
            args.push("--model".to_owned());
            args.push(m.to_owned());
        }
        if let Some(ext) = extension_path {
            args.push("--extension".to_owned());
            args.push(ext.to_string_lossy().into_owned());
        }
        args.extend(self.config.extra_args.iter().cloned());
        args.extend(custom_args.iter().cloned());

        let mut env = self.config.env.clone();
        env.extend(custom_env.iter().map(|(k, v)| (k.clone(), v.clone())));

        let ledger_registration = self
            .config
            .ledger
            .as_ref()
            .map(|ledger| LedgerRegistration {
                ledger: Arc::clone(ledger),
                provider: PI_PROVIDER_ID.to_owned(),
                kind: agent_id
                    .map(|id| format!("pi-rpc:{id}"))
                    .unwrap_or_else(|| "pi-rpc".to_owned()),
            });

        let rpc_config = JsonlRpcConfig {
            program: self.config.command.clone(),
            args,
            cwd: cwd.map(PathBuf::from),
            env,
            remove_env: Vec::new(),
            launch_wrap: launch_wrap.or_else(|| self.config.launch_wrap.clone()),
            control_timeout: self.config.control_timeout,
            graceful_shutdown_timeout: self.config.graceful_shutdown_timeout,
            force_shutdown_timeout: self.config.force_shutdown_timeout,
            graceful_signal_scope: self.config.graceful_signal_scope,
            max_line_bytes: 16 * 1024 * 1024,
            ledger_registration,
        };

        let proc = JsonlRpcProcess::spawn(rpc_config)
            .await
            .map_err(map_rpc_error)?;
        Ok(Arc::new(proc))
    }

    async fn create_or_resume_session(
        &self,
        handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<dyn AgentSession>, AgentProviderError> {
        let system_prompt = config
            .provider_options
            .get("systemPrompt")
            .or_else(|| config.provider_options.get("system_prompt"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());

        let generated_extension = if let Some(prompt) = system_prompt {
            let base = self
                .config
                .extensions_dir
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("lyrel-pi-extensions"));
            Some(write_system_prompt_extension(
                &base,
                &config.agent_id,
                prompt,
            )?)
        } else {
            None
        };

        let session_file_arg = handle.as_ref().and_then(|h| {
            h.metadata
                .get("sessionFile")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some(h.session_id.clone()))
        });

        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        let proc = self
            .spawn_rpc(
                Some(&config.cwd),
                session_file_arg.as_deref(),
                config.model.as_deref(),
                generated_extension.as_deref(),
                config.launch_wrap.clone(),
                Some(&config.agent_id),
                &custom_env,
                &custom_args,
            )
            .await?;

        let mut detected_mcp = PiMcpDetection {
            mcp_kind: PiMcpKind::None,
            detected_extensions: Vec::new(),
            has_builtin_mcp: false,
            has_pi_mcp_adapter: false,
        };
        if let Ok(resp) = proc.request(json!({ "type": "get_commands" })).await {
            let cmds = parse_pi_commands(&resp);
            detected_mcp = self
                .config
                .extension_registry
                .detect_mcp_from_commands(&cmds);
        }

        let mut model_caps = HashMap::new();
        let mut model_providers = HashMap::new();
        if let Ok(resp) = proc
            .request(json!({ "type": "get_available_models" }))
            .await
        {
            for model in parse_pi_models(&resp) {
                let supports_img = model_supports_images(&model);
                model_caps.insert(model.id.clone(), supports_img);
                if let Some(raw_id) = model.metadata.get("modelId").and_then(Value::as_str) {
                    model_caps.insert(raw_id.to_owned(), supports_img);
                }
                if let Some(p) = model
                    .metadata
                    .get("upstreamProvider")
                    .and_then(Value::as_str)
                {
                    model_providers.insert(model.id.clone(), p.to_owned());
                    if let Some(raw_id) = model.metadata.get("modelId").and_then(Value::as_str) {
                        model_providers.insert(raw_id.to_owned(), p.to_owned());
                    }
                }
            }
        }

        if let Some(ref level) = config.thinking
            && !level.trim().is_empty()
        {
            let _ = proc
                .request(json!({ "type": "set_thinking_level", "level": level }))
                .await;
        }

        let mut session_id = handle
            .as_ref()
            .map(|h| h.session_id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let mut session_file = handle
            .as_ref()
            .and_then(|h| h.metadata.get("sessionFile").and_then(Value::as_str))
            .map(ToOwned::to_owned);

        if let Ok(state_resp) = proc.request(json!({ "type": "get_state" })).await {
            let data = state_resp.get("data").unwrap_or(&state_resp);
            if let Some(id) = data
                .get("sessionId")
                .or_else(|| data.get("session_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                session_id = id.to_owned();
            }
            if let Some(file) = data
                .get("sessionFile")
                .or_else(|| data.get("session_file"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                session_file = Some(file.to_owned());
            }
        }

        let images_dir = self
            .config
            .images_dir
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("lyrel-pi-images"))
            .join(&config.agent_id);

        let session = PiAgentSession::new(
            session_id,
            session_file,
            config.model,
            config.thinking,
            config.launch_wrap,
            proc,
            self.config.extension_registry.clone(),
            detected_mcp,
            model_caps,
            model_providers,
            generated_extension,
            images_dir,
        );
        Ok(Arc::new(session))
    }
}

impl ProviderClient for PiProvider {
    fn provider_id(&self) -> &str {
        PI_PROVIDER_ID
    }

    fn label(&self) -> &str {
        "Pi"
    }

    fn description(&self) -> &str {
        "Pi coding agent CLI via RPC mode"
    }

    fn docs_url(&self) -> Option<&str> {
        Some("https://github.com/badlogic/pi-mono")
    }

    fn default_mode_id(&self) -> Option<&str> {
        Some("default")
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let env_map = self.config.env.clone();
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            let roots = resolve_pi_session_roots(&env_map);
            let mut imported = Vec::new();
            for root in roots {
                if !root.is_dir() {
                    continue;
                }
                collect_pi_sessions_recursive(&root, &mut imported);
            }
            imported.sort_by(|a, b| b.timestamp.cmp(&a.timestamp).then_with(|| a.path.cmp(&b.path)));
            let mut out = Vec::new();
            for sess in imported {
                if let Some(ref target_cwd) = cwd_filter {
                    let matches_cwd = sess
                        .cwd
                        .as_deref()
                        .is_some_and(|c| c.trim_end_matches('/') == target_cwd.trim_end_matches('/'));
                    if !matches_cwd {
                        continue;
                    }
                }
                if let Some(ref q) = query_filter
                    && !q.is_empty()
                {
                    let hay = format!(
                        "{} {} {} {}",
                        sess.session_id,
                        sess.title.as_deref().unwrap_or_default(),
                        sess.first_prompt_preview.as_deref().unwrap_or_default(),
                        sess.cwd.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    if !hay.contains(q) {
                        continue;
                    }
                }
                out.push(ImportableProviderSession {
                    provider_handle_id: sess.path,
                    cwd: sess.cwd.unwrap_or_default(),
                    title: sess.title,
                    first_prompt_preview: sess.first_prompt_preview,
                    last_prompt_preview: sess.last_prompt_preview,
                    last_activity_at: sess.timestamp.unwrap_or_default(),
                });
                if limit > 0 && out.len() >= limit {
                    break;
                }
            }
            Ok(out)
        })
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        Self::pi_capabilities()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        CatalogRefreshPolicy::Background
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        resolve_binary_on_path(&self.config.command).and_then(|p| stat_binary_fingerprint(&p))
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.config.launch_wrap.clone()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        Some(Arc::new(CliProviderInstallationHooks {
            provider: PI_PROVIDER_ID.to_owned(),
            binary: self.config.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let cmd = self.config.command.clone();
        Box::pin(async move { resolve_binary_on_path(&cmd).is_some() })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(AgentProviderError::Cancelled);
            }
            let empty_env = BTreeMap::new();
            let proc = tokio::select! {
                _ = cancel.cancelled() => return Err(AgentProviderError::Cancelled),
                res = self.spawn_rpc(cwd_owned.as_deref(), None, None, None, None, Some("catalog"), &empty_env, &[]) => res?,
            };
            let models_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_available_models" })) => res,
            };
            let cmds_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_commands" })) => res,
            };
            let state_res = tokio::select! {
                _ = cancel.cancelled() => {
                    proc.shutdown().await;
                    return Err(AgentProviderError::Cancelled);
                }
                res = proc.request(json!({ "type": "get_state" })) => res,
            };
            proc.shutdown().await;

            let mut models = models_res.map(|r| parse_pi_models(&r)).unwrap_or_default();
            if let Ok(ref state) = state_res {
                let data = state.get("data").unwrap_or(state);
                mark_pi_default_model(&mut models, data);
            }
            let cmds = cmds_res.map(|r| parse_pi_commands(&r)).unwrap_or_default();
            let slash_commands = cmds
                .into_iter()
                .map(|c| AgentSlashCommand {
                    name: c.name,
                    description: c.description,
                    argument_hint: None,
                    kind: c.source.unwrap_or_else(|| "extension".to_owned()),
                })
                .collect();

            Ok(ProviderCatalog {
                provider: PI_PROVIDER_ID.to_owned(),
                available: true,
                capabilities: Self::pi_capabilities(),
                models,
                modes: vec![AgentModeDefinition {
                    id: "default".to_owned(),
                    label: "Default".to_owned(),
                    description: Some("Standard Pi RPC execution mode.".to_owned()),
                    ..Default::default()
                }],
                slash_commands,
                controls: Vec::new(),
            })
        })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let cmd = self.config.command.clone();
        let ext_count = self.config.extension_registry.len();
        Box::pin(async move {
            match resolve_binary_on_path(&cmd) {
                Some(path) => format!(
                    "provider=pi command={} extensions={ext_count} available=true",
                    path.display()
                ),
                None => format!(
                    "provider=pi command={cmd} extensions={ext_count} available=false (binary not found on PATH)"
                ),
            }
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume_session(None, config).await })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move { self.create_or_resume_session(Some(handle), config).await })
    }
}

#[derive(Debug, Clone)]
struct PendingUiRequest {
    method: String,
    is_question: bool,
    options: Vec<PermissionOption>,
}

struct ActivePiTool {
    name: String,
    title: String,
    args: Value,
    detail: ToolCallDetail,
}

struct PiSessionState {
    status: AgentStatus,
    active_turn_id: Option<String>,
    active_turn_gen: Option<u64>,
    model: Option<String>,
    thinking: Option<String>,
    session_file: Option<String>,
    detected_mcp: PiMcpDetection,
    model_image_caps: HashMap<String, bool>,
    model_providers: HashMap<String, String>,
    pending_ui: HashMap<String, PendingUiRequest>,
    streaming_thinking: HashMap<u64, String>,
    streaming_text: HashMap<u64, String>,
    active_tools: HashMap<String, ActivePiTool>,
}

/// Live Pi agent session backed by [`JsonlRpcProcess`].
pub struct PiAgentSession {
    session_id: String,
    session_nonce: String,
    launch_wrap: Option<LaunchWrap>,
    proc: Arc<JsonlRpcProcess>,
    events: broadcast::Sender<AgentStreamEvent>,
    state: Arc<Mutex<PiSessionState>>,
    turn_seq: AtomicU64,
    turn_gen: AtomicU64,
    turn_abort_notify: Arc<Notify>,
    closed: AtomicBool,
    generated_extension: Option<PathBuf>,
    images_dir: PathBuf,
    event_pump: Mutex<Option<JoinHandle<()>>>,
    turn_lock: AsyncMutex<()>,
}

impl PiAgentSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        session_id: String,
        session_file: Option<String>,
        model: Option<String>,
        thinking: Option<String>,
        launch_wrap: Option<LaunchWrap>,
        proc: Arc<JsonlRpcProcess>,
        registry: PiExtensionRegistry,
        detected_mcp: PiMcpDetection,
        model_image_caps: HashMap<String, bool>,
        model_providers: HashMap<String, String>,
        generated_extension: Option<PathBuf>,
        images_dir: PathBuf,
    ) -> Self {
        let (events, _) = broadcast::channel(512);
        let state = Arc::new(Mutex::new(PiSessionState {
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_gen: None,
            model,
            thinking,
            session_file,
            detected_mcp,
            model_image_caps,
            model_providers,
            pending_ui: HashMap::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }));

        let mut rx = proc.subscribe();
        let pump_events = events.clone();
        let pump_state = Arc::clone(&state);
        let pump_session_id = session_id.clone();

        let event_pump = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(JsonlRpcEvent::Message(msg)) => {
                        handle_pi_event(
                            &pump_session_id,
                            &registry,
                            &pump_state,
                            &pump_events,
                            &msg,
                        );
                    }
                    Ok(JsonlRpcEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                        let mut guard = pump_state.lock().unwrap_or_else(|e| e.into_inner());
                        guard.status = AgentStatus::Closed;
                        guard.active_turn_id = None;
                        guard.active_turn_gen = None;
                        guard.pending_ui.clear();
                        drop(guard);
                        let _ = pump_events.send(AgentStreamEvent::StatusChanged {
                            status: AgentStatus::Closed,
                        });
                        break;
                    }
                    Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                    | Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        });

        let session_nonce = Uuid::new_v4().simple().to_string()[..8].to_owned();
        Self {
            session_id,
            session_nonce,
            launch_wrap,
            proc,
            events,
            state,
            turn_seq: AtomicU64::new(1),
            turn_gen: AtomicU64::new(1),
            turn_abort_notify: Arc::new(Notify::new()),
            closed: AtomicBool::new(false),
            generated_extension,
            images_dir,
            event_pump: Mutex::new(Some(event_pump)),
            turn_lock: AsyncMutex::new(()),
        }
    }

    /// Returns the MCP integration detected via `get_commands` during session initialization.
    pub fn detected_mcp(&self) -> PiMcpDetection {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .detected_mcp
            .clone()
    }

    /// Returns the generated `before_agent_start` extension file path, if any.
    pub fn generated_extension_path(&self) -> Option<&Path> {
        self.generated_extension.as_deref()
    }

    fn current_model_supports_images(&self) -> bool {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .model
            .as_deref()
            .and_then(|m| guard.model_image_caps.get(m).copied())
            .unwrap_or(false)
    }
}

impl AgentSession for PiAgentSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn_id
            .clone()
    }

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let _guard = self.turn_lock.lock().await;
            if self.closed.load(Ordering::SeqCst) || !self.proc.is_alive() {
                return Err(AgentProviderError::Other {
                    code: "pi_session_closed",
                    message: "Pi session is closed".to_owned(),
                });
            }

            let supports_images = self.current_model_supports_images();
            let prepared = prepare_pi_prompt(
                &prompt.text,
                &prompt.attachments,
                supports_images,
                &self.images_dir,
            )?;

            let turn_id = format!(
                "pi-turn-{}-{}",
                self.session_nonce,
                self.turn_seq.fetch_add(1, Ordering::Relaxed)
            );
            let my_gen = self.turn_gen.fetch_add(1, Ordering::SeqCst) + 1;
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.status = AgentStatus::Running;
                st.active_turn_id = Some(turn_id.clone());
                st.active_turn_gen = Some(my_gen);
                st.streaming_thinking.clear();
                st.streaming_text.clear();
                st.active_tools.clear();
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            let _ = self.events.send(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            let _ = self.events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: Some(format!("pi-user:{turn_id}")),
            });

            let mut rx = self.proc.subscribe();
            let mut payload = json!({
                "type": "prompt",
                "message": prepared.message,
            });
            if !prepared.images.is_empty() {
                payload["images"] = Value::Array(prepared.images);
            }
            if let Some(cid) = prompt.client_message_id {
                payload["clientMessageId"] = Value::String(cid);
            }

            // Long-turn send MUST have NO timeout!
            self.proc
                .send_unbounded(payload)
                .await
                .map_err(map_rpc_error)?;

            let mut interrupted = false;
            let error;
            loop {
                if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                    interrupted = true;
                    error = None;
                    break;
                }
                tokio::select! {
                    biased;
                    _ = self.turn_abort_notify.notified() => {
                        if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                            interrupted = true;
                            error = None;
                            break;
                        }
                    }
                    recv = rx.recv() => {
                        match recv {
                            Ok(JsonlRpcEvent::Message(msg)) => {
                                let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
                                if mtype == "agent_end" || mtype == "turn_completed" {
                                    if self.turn_gen.load(Ordering::SeqCst) != my_gen {
                                        // Stale agent_end from an already-aborted turn generation.
                                        continue;
                                    }
                                    let (msg_interrupted, msg_error) = extract_pi_agent_end_outcome(&msg);
                                    interrupted = msg
                                        .get("interrupted")
                                        .or_else(|| msg.get("aborted"))
                                        .and_then(Value::as_bool)
                                        .unwrap_or(msg_interrupted);
                                    error = msg
                                        .get("error")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .or(msg_error);
                                    break;
                                }
                            }
                            Ok(JsonlRpcEvent::Exited { stderr_tail, .. }) => {
                                error = Some(if stderr_tail_nonempty(&stderr_tail) {
                                    format!("Pi process exited: {stderr_tail}")
                                } else {
                                    "Pi process exited during turn".to_owned()
                                });
                                break;
                            }
                            Err(broadcast::error::RecvError::Closed) => {
                                error = Some("Pi process exited during turn".to_owned());
                                break;
                            }
                            Ok(JsonlRpcEvent::ParseError { .. } | JsonlRpcEvent::LineTooLong { .. })
                            | Err(broadcast::error::RecvError::Lagged(_)) => {}
                        }
                    }
                }
            }

            let next_status = if error.is_some() {
                AgentStatus::Error
            } else {
                AgentStatus::Idle
            };
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.active_turn_gen == Some(my_gen) {
                    st.status = next_status;
                    st.active_turn_id = None;
                    st.active_turn_gen = None;
                }
            }
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: next_status,
            });
            let _ = self.events.send(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error.clone(),
            });

            Ok(AgentRunResult {
                turn_id,
                status: next_status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            let Some(turn_id) = self.active_turn_id() else {
                return SteerResult::Unavailable {
                    reason: "no active turn".to_owned(),
                };
            };
            match self
                .proc
                .request(json!({ "type": "steer", "message": prompt.text }))
                .await
            {
                Ok(_) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let mut retracted = Vec::new();
            // Contract: ALWAYS send `clear_queue` strictly BEFORE `abort`.
            if let Ok(resp) = self.proc.request(json!({ "type": "clear_queue" })).await {
                let data = resp.get("data").unwrap_or(&resp);
                for key in ["cleared", "steering", "retracted"] {
                    if let Some(arr) = data.get(key).and_then(Value::as_array) {
                        for item in arr {
                            if let Some(s) = item.as_str() {
                                retracted.push(s.to_owned());
                            } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                                retracted.push(s.to_owned());
                            }
                        }
                    }
                }
            }
            let _ = self.proc.request(json!({ "type": "abort" })).await;
            self.turn_gen.fetch_add(1, Ordering::SeqCst);
            {
                let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if st.status == AgentStatus::Running {
                    st.status = AgentStatus::Idle;
                }
                st.active_turn_id = None;
                st.active_turn_gen = None;
            }
            self.turn_abort_notify.notify_waiters();
            retracted
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let pending = self
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_ui
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let wire = build_extension_ui_response(&response, &pending);
            self.proc
                .send_notification(wire)
                .await
                .map_err(map_rpc_error)?;

            let _ = self.events.send(AgentStreamEvent::PermissionResolved {
                permission_id: response.permission_id,
                option_id: response.option_id,
                cancelled: response.cancelled,
                auto_denied_for_steer: false,
                message: response.message,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        _options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let (split_provider, split_model_id) = match model.split_once('/') {
                Some((p, id)) if !p.is_empty() && !id.is_empty() => (Some(p.to_owned()), id.to_owned()),
                _ => (None, model.clone()),
            };
            let upstream_provider = split_provider.or_else(|| {
                let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                st.model_providers.get(&model).cloned()
            });
            let mut req = json!({ "type": "set_model", "modelId": split_model_id });
            if let Some(p) = upstream_provider {
                req["provider"] = Value::String(p);
            }
            let resp = self.proc.request(req).await.map_err(map_rpc_error)?;
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.model = Some(model.clone());
            if let Some(supports) = resp
                .get("data")
                .and_then(|d| d.get("supportsImages").or_else(|| d.get("imageInput")))
                .and_then(Value::as_bool)
            {
                st.model_image_caps.insert(model, supports);
            }
            Ok(())
        })
    }

    fn set_mode(&self, _mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async { Ok(()) })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                self.proc
                    .request(json!({ "type": "set_thinking_level", "level": level }))
                    .await
                    .map_err(map_rpc_error)?;
            }
            self.state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .thinking = thinking;
            Ok(())
        })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Ok(RewindResult::NotApplied {
                reason: "Pi RPC provider does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        let mut metadata = BTreeMap::new();
        if let Some(ref file) = self
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .session_file
        {
            metadata.insert("sessionFile".to_owned(), Value::String(file.clone()));
        }
        metadata.insert(
            "detectedMcp".to_owned(),
            serde_json::to_value(self.detected_mcp().mcp_kind).unwrap_or(Value::Null),
        );
        Some(AgentPersistenceHandle {
            provider: PI_PROVIDER_ID.to_owned(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata,
        })
    }

    fn can_stop_runtime(&self) -> bool {
        self.status() != AgentStatus::Running
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.launch_wrap.as_ref()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if self.closed.swap(true, Ordering::SeqCst) {
                return;
            }
            self.proc.shutdown().await;
            if let Some(handle) = self
                .event_pump
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            if let Some(ref ext_path) = self.generated_extension {
                let _ = std::fs::remove_file(ext_path);
            }
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = AgentStatus::Closed;
            st.active_turn_id = None;
            st.pending_ui.clear();
            drop(st);
            let _ = self.events.send(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

fn handle_pi_event(
    session_id: &str,
    registry: &PiExtensionRegistry,
    state: &Arc<Mutex<PiSessionState>>,
    events: &broadcast::Sender<AgentStreamEvent>,
    msg: &Value,
) {
    let mtype = msg.get("type").and_then(Value::as_str).unwrap_or_default();
    match mtype {
        "extension_ui_request" => {
            let Some(req_id) = msg.get("id").and_then(Value::as_str) else {
                return;
            };
            let method = msg
                .get("method")
                .and_then(Value::as_str)
                .unwrap_or("confirm")
                .to_owned();
            if matches!(
                method.as_str(),
                "notify" | "setStatus" | "setTitle" | "setWidget"
            ) {
                let _ = events.send(AgentStreamEvent::TimelineItem {
                    item: json!({
                        "type": "extension_ui_notice",
                        "method": method,
                        "title": msg.get("title"),
                        "message": msg.get("message"),
                        "timestamp": Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
                    }),
                    turn_id: state
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .active_turn_id
                        .clone(),
                    turn_trigger: false,
                    client_message_id: None,
                    identity: Some(format!("pi-ui:{req_id}")),
                });
                return;
            }

            let title = msg
                .get("title")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let message = msg
                .get("message")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);

            let (is_question, options, questions) = match method.as_str() {
                "confirm" => (
                    false,
                    vec![
                        PermissionOption {
                            option_id: "allow".to_owned(),
                            label: "Allow".to_owned(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: None,
                        },
                        PermissionOption {
                            option_id: "deny".to_owned(),
                            label: "Deny".to_owned(),
                            kind: PermissionOptionKind::RejectOnce,
                            description: None,
                        },
                    ],
                    Vec::new(),
                ),
                "select" => {
                    let q_opts: Vec<QuestionOption> = msg
                        .get("options")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    if let Some(s) = item.as_str() {
                                        Some(QuestionOption {
                                            label: s.to_owned(),
                                            description: None,
                                        })
                                    } else {
                                        item.get("label").and_then(Value::as_str).map(|l| {
                                            QuestionOption {
                                                label: l.to_owned(),
                                                description: item
                                                    .get("description")
                                                    .and_then(Value::as_str)
                                                    .map(ToOwned::to_owned),
                                            }
                                        })
                                    }
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    let p_opts: Vec<PermissionOption> = q_opts
                        .iter()
                        .enumerate()
                        .map(|(idx, o)| PermissionOption {
                            option_id: format!("opt-{idx}"),
                            label: o.label.clone(),
                            kind: PermissionOptionKind::AllowOnce,
                            description: o.description.clone(),
                        })
                        .collect();
                    let q_step = QuestionPromptStep {
                        id: req_id.to_owned(),
                        question: message
                            .clone()
                            .or_else(|| title.clone())
                            .unwrap_or_else(|| "Select an option".to_owned()),
                        required: true,
                        multi_select: false,
                        options: q_opts,
                    };
                    (true, p_opts, vec![q_step])
                }
                _ => {
                    let q_step = QuestionPromptStep {
                        id: req_id.to_owned(),
                        question: message
                            .clone()
                            .or_else(|| title.clone())
                            .unwrap_or_else(|| "Provide input".to_owned()),
                        required: true,
                        multi_select: false,
                        options: Vec::new(),
                    };
                    (true, Vec::new(), vec![q_step])
                }
            };

            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.pending_ui.insert(
                    req_id.to_owned(),
                    PendingUiRequest {
                        method: method.clone(),
                        is_question,
                        options: options.clone(),
                    },
                );
                st.active_turn_id.clone()
            };

            let request = PermissionRequest {
                permission_id: req_id.to_owned(),
                agent_id: session_id.to_owned(),
                turn_id,
                tool_name: format!("pi:{method}"),
                title,
                description: message,
                input: msg.clone(),
                options,
                is_question,
                questions,
            };
            let _ = events.send(AgentStreamEvent::PermissionRequested { request });
        }
        "message_update" => {
            if let Some(usage) = msg.get("usage").and_then(Value::as_object) {
                let input_tokens = usage
                    .get("input")
                    .or_else(|| usage.get("inputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .saturating_add(usage.get("cacheRead").and_then(Value::as_u64).unwrap_or(0));
                let output_tokens = usage
                    .get("output")
                    .or_else(|| usage.get("outputTokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if input_tokens > 0 || output_tokens > 0 {
                    let _ = events.send(AgentStreamEvent::UsageUpdated {
                        input_tokens,
                        output_tokens,
                    });
                }
            }

            let Some(ev) = msg.get("assistantMessageEvent").and_then(Value::as_object) else {
                return;
            };
            let ev_type = ev.get("type").and_then(Value::as_str).unwrap_or_default();
            let content_idx = ev.get("contentIndex").and_then(Value::as_u64).unwrap_or(0);

            match ev_type {
                "thinking_start" | "thinking_delta" | "thinking_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_thinking.entry(content_idx).or_default();
                        if ev_type == "thinking_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "thinking_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "reasoning",
                            "text": full_text,
                            "contentIndex": content_idx,
                        }),
                        turn_id: turn_id.clone(),
                        turn_trigger: false,
                        client_message_id: None,
                        identity: Some(format!("pi-thinking:{turn_key}:{content_idx}")),
                    });
                }
                "text_start" | "text_delta" | "text_end" => {
                    let (turn_id, full_text) = {
                        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                        let tid = st.active_turn_id.clone();
                        let entry = st.streaming_text.entry(content_idx).or_default();
                        if ev_type == "text_delta" {
                            if let Some(delta) = ev.get("delta").and_then(Value::as_str) {
                                entry.push_str(delta);
                            }
                        } else if ev_type == "text_end"
                            && let Some(content) = ev.get("content").and_then(Value::as_str)
                        {
                            *entry = content.to_owned();
                        }
                        (tid, entry.clone())
                    };
                    if full_text.is_empty() {
                        return;
                    }
                    let turn_key = turn_id.as_deref().unwrap_or("turn");
                    let msg_id = msg
                        .get("message")
                        .and_then(|m| m.get("responseId"))
                        .and_then(Value::as_str)
                        .map(|r| format!("{r}:{content_idx}"))
                        .unwrap_or_else(|| format!("pi-msg:{turn_key}:{content_idx}"));
                    let _ = events.send(AgentStreamEvent::TimelineItem {
                        item: json!({
                            "type": "assistant_message",
                            "text": full_text,
                            "messageId": msg_id,
                        }),
                        turn_id: turn_id.clone(),
                        turn_trigger: false,
                        client_message_id: None,
                        identity: Some(format!("pi-text:{turn_key}:{content_idx}")),
                    });
                }
                _ => {}
            }
        }
        "tool_execution_start" => {
            let tool_name = msg
                .get("toolName")
                .or_else(|| msg.get("tool_name"))
                .and_then(Value::as_str)
                .unwrap_or("tool");
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or(tool_name)
                .to_owned();
            let args = msg.get("args").cloned().unwrap_or(Value::Null);
            let detail = registry.normalize_tool_call(tool_name, &args);
            let title = tool_call_title(tool_name, &detail);
            let turn_id = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.active_tools.insert(
                    tool_call_id.clone(),
                    ActivePiTool {
                        name: tool_name.to_owned(),
                        title: title.clone(),
                        args: args.clone(),
                        detail: detail.clone(),
                    },
                );
                st.active_turn_id.clone()
            };
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "tool_call",
                    "callId": tool_call_id,
                    "toolCallId": tool_call_id,
                    "name": tool_name,
                    "toolName": tool_name,
                    "title": title,
                    "status": "running",
                    "input": args,
                    "detail": detail,
                }),
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("pi-tool:{tool_call_id}")),
            });
        }
        "tool_execution_end" => {
            let tool_call_id = msg
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_owned();
            let is_error = msg.get("isError").and_then(Value::as_bool).unwrap_or(false);
            let result_val = msg.get("result").cloned().unwrap_or(Value::Null);
            let (turn_id, prior) = {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                let prev = st.active_tools.remove(&tool_call_id);
                (st.active_turn_id.clone(), prev)
            };
            let tool_name = prior
                .as_ref()
                .map(|p| p.name.clone())
                .or_else(|| {
                    msg.get("toolName")
                        .or_else(|| msg.get("tool_name"))
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "tool".to_owned());
            let title = prior
                .as_ref()
                .map(|p| p.title.clone())
                .unwrap_or_else(|| tool_name.clone());
            let args = prior
                .as_ref()
                .map(|p| p.args.clone())
                .unwrap_or(Value::Null);
            let detail = prior.map(|p| p.detail);
            let status = if is_error { "failed" } else { "completed" };
            let mut item = json!({
                "type": "tool_call",
                "callId": tool_call_id,
                "toolCallId": tool_call_id,
                "name": tool_name,
                "toolName": tool_name,
                "title": title,
                "status": status,
                "input": args,
                "output": result_val,
            });
            if let Some(d) = detail {
                item["detail"] = serde_json::to_value(d).unwrap_or(Value::Null);
            }
            if is_error {
                let err_text = extract_pi_result_text(&result_val)
                    .unwrap_or_else(|| "Tool execution failed".to_owned());
                item["error"] = Value::String(err_text);
            }
            let _ = events.send(AgentStreamEvent::TimelineItem {
                item,
                turn_id,
                turn_trigger: false,
                client_message_id: None,
                identity: Some(format!("pi-tool:{tool_call_id}")),
            });
        }
        "tasks_updated" => {
            if let Some(items) = msg
                .get("items")
                .and_then(|v| serde_json::from_value::<Vec<TaskTrackItem>>(v.clone()).ok())
            {
                let _ = events.send(AgentStreamEvent::TasksUpdated { items });
            }
        }
        "usage" => {
            let input_tokens = msg
                .get("input")
                .or_else(|| msg.get("inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let output_tokens = msg
                .get("output")
                .or_else(|| msg.get("outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let _ = events.send(AgentStreamEvent::UsageUpdated {
                input_tokens,
                output_tokens,
            });
        }
        _ => {}
    }
}

fn build_extension_ui_response(response: &PermissionResponse, pending: &PendingUiRequest) -> Value {
    if response.cancelled {
        return json!({
            "type": "extension_ui_response",
            "id": response.permission_id,
            "cancelled": true,
        });
    }
    match pending.method.as_str() {
        "confirm" => {
            let confirmed = response
                .option_id
                .as_deref()
                .and_then(|id| pending.options.iter().find(|o| o.option_id == id))
                .is_some_and(|o| o.kind.is_allow());
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "confirmed": confirmed,
            })
        }
        "select" => {
            let chosen = response
                .answers
                .first()
                .and_then(|a| a.value.clone())
                .or_else(|| {
                    response
                        .option_id
                        .as_deref()
                        .and_then(|id| pending.options.iter().find(|o| o.option_id == id))
                        .map(|o| o.label.clone())
                })
                .or_else(|| response.option_id.clone())
                .unwrap_or_default();
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "value": chosen,
            })
        }
        _ => {
            let value = if pending.is_question {
                response
                    .answers
                    .first()
                    .and_then(|a| a.value.clone())
                    .or_else(|| response.message.clone())
                    .unwrap_or_default()
            } else {
                response.message.clone().unwrap_or_default()
            };
            json!({
                "type": "extension_ui_response",
                "id": response.permission_id,
                "value": value,
            })
        }
    }
}

fn parse_pi_commands(resp: &Value) -> Vec<PiCommandInfo> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("commands")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<PiCommandInfo>(item.clone()).ok())
        .collect()
}

fn tool_call_title(tool_name: &str, detail: &ToolCallDetail) -> String {
    match detail {
        ToolCallDetail::Read { path, .. } if !path.is_empty() => format!("Read {path}"),
        ToolCallDetail::Edit { path, .. } if !path.is_empty() => format!("Edit {path}"),
        ToolCallDetail::Write { path, .. } if !path.is_empty() => format!("Write {path}"),
        ToolCallDetail::Shell { command, .. } if !command.is_empty() => command.clone(),
        ToolCallDetail::Search { query, .. } if !query.is_empty() => format!("Search {query}"),
        _ => tool_name.to_owned(),
    }
}

fn extract_pi_result_text(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return Some(s.to_owned());
    }
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

fn resolve_pi_thinking_options(item: &Value) -> (Vec<AgentThinkingOption>, Option<String>) {
    let supports_reasoning = item
        .get("reasoning")
        .or_else(|| item.get("thinking"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let level_map = item.get("thinkingLevelMap").and_then(Value::as_object);
    if !supports_reasoning && level_map.is_none() {
        return (Vec::new(), None);
    }

    const ALL_LEVELS: [(&str, &str); 7] = [
        ("off", "Off"),
        ("minimal", "Minimal"),
        ("low", "Low"),
        ("medium", "Medium"),
        ("high", "High"),
        ("xhigh", "Extra High"),
        ("max", "Max"),
    ];

    let mut options = Vec::new();
    for (id, label) in ALL_LEVELS {
        let allowed = match level_map {
            Some(map) => match map.get(id) {
                Some(Value::Null) => false,
                Some(_) => true,
                None => !matches!(id, "xhigh" | "max"),
            },
            None => id != "max",
        };
        if allowed {
            let display_label = if id == "xhigh" && level_map.and_then(|m| m.get("max")).is_none() {
                "Max"
            } else {
                label
            };
            options.push(AgentThinkingOption {
                id: id.to_owned(),
                label: display_label.to_owned(),
                is_default: None,
            });
        }
    }

    let default_id = if options.iter().any(|o| o.id == "medium") {
        Some("medium".to_owned())
    } else if options.iter().any(|o| o.id == "max") {
        Some("max".to_owned())
    } else if options.iter().any(|o| o.id == "high") {
        Some("high".to_owned())
    } else {
        options.first().map(|o| o.id.clone())
    };
    if let Some(ref def) = default_id {
        for opt in &mut options {
            if &opt.id == def {
                opt.is_default = Some(true);
            }
        }
    }
    (options, default_id)
}

fn parse_pi_models(resp: &Value) -> Vec<AgentModelDefinition> {
    let data = resp.get("data").unwrap_or(resp);
    let arr = data
        .get("models")
        .and_then(Value::as_array)
        .or_else(|| data.as_array());
    let Some(arr) = arr else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| {
            let raw_id = item.get("id").and_then(Value::as_str)?;
            let upstream = item
                .get("provider")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let aliases = match upstream {
                Some(p) if !raw_id.contains('/') => vec![format!("{p}/{raw_id}")],
                _ => Vec::new(),
            };
            let label = item
                .get("label")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .unwrap_or(raw_id);
            let mut metadata = BTreeMap::new();
            if let Some(input) = item.get("input") {
                metadata.insert("input".to_owned(), input.clone());
            }
            if let Some(supports) = item
                .get("supportsImages")
                .or_else(|| item.get("imageInput"))
            {
                metadata.insert("supportsImages".to_owned(), supports.clone());
            }
            if let Some(ctx) = item
                .get("contextWindow")
                .or_else(|| item.get("context_window"))
            {
                metadata.insert("contextWindow".to_owned(), ctx.clone());
            }
            if let Some(max_tok) = item.get("maxTokens").or_else(|| item.get("max_tokens")) {
                metadata.insert("maxTokens".to_owned(), max_tok.clone());
            }
            if let Some(p) = upstream {
                metadata.insert(
                    "upstreamProvider".to_owned(),
                    Value::String(p.to_owned()),
                );
                metadata.insert("modelId".to_owned(), Value::String(raw_id.to_owned()));
            }
            let (thinking_options, default_thinking_option_id) = resolve_pi_thinking_options(item);
            Some(AgentModelDefinition {
                provider: PI_PROVIDER_ID.to_owned(),
                id: raw_id.to_owned(),
                aliases,
                label: label.to_owned(),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                is_default: item.get("isDefault").and_then(Value::as_bool),
                is_selectable: Some(true),
                thinking_options,
                default_thinking_option_id,
                metadata,
            })
        })
        .collect()
}

fn is_image_attachment(attachment: &Value) -> bool {
    if let Some(t) = attachment.get("type").and_then(Value::as_str)
        && t.eq_ignore_ascii_case("image")
    {
        return true;
    }
    if let Some(mime) = attachment
        .get("mimeType")
        .or_else(|| attachment.get("mediaType"))
        .and_then(Value::as_str)
        && mime.to_ascii_lowercase().starts_with("image/")
    {
        return true;
    }
    attachment
        .get("dataUrl")
        .and_then(Value::as_str)
        .is_some_and(|u| u.starts_with("data:image/"))
}

fn decode_image_attachment(attachment: &Value) -> Result<(Vec<u8>, String), AgentProviderError> {
    if let Some(data_url) = attachment.get("dataUrl").and_then(Value::as_str)
        && let Some(rest) = data_url.strip_prefix("data:")
        && let Some((header, b64)) = rest.split_once(";base64,")
    {
        let bytes =
            BASE64_STANDARD
                .decode(b64.trim())
                .map_err(|err| AgentProviderError::Other {
                    code: "pi_image_decode_failed",
                    message: format!("invalid base64 image dataUrl: {err}"),
                })?;
        return Ok((bytes, header.to_owned()));
    }
    if let Some(b64) = attachment.get("data").and_then(Value::as_str) {
        let mime = attachment
            .get("mimeType")
            .or_else(|| attachment.get("mediaType"))
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_owned();
        let bytes =
            BASE64_STANDARD
                .decode(b64.trim())
                .map_err(|err| AgentProviderError::Other {
                    code: "pi_image_decode_failed",
                    message: format!("invalid base64 image data: {err}"),
                })?;
        return Ok((bytes, mime));
    }
    Err(AgentProviderError::Other {
        code: "pi_image_decode_failed",
        message: "image attachment missing data, dataUrl, or path".to_owned(),
    })
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        _ => "png",
    }
}

fn append_marker(message: &mut String, marker: &str) {
    if !message.is_empty() {
        message.push('\n');
    }
    message.push_str(marker);
}

fn string_field(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| value.get(*k).and_then(Value::as_str))
        .map(ToOwned::to_owned)
}

fn stderr_tail_nonempty(s: &str) -> bool {
    !s.trim().is_empty()
}

fn map_rpc_error(err: JsonlRpcError) -> AgentProviderError {
    AgentProviderError::Other {
        code: err.code(),
        message: err.to_string(),
    }
}

fn mark_pi_default_model(models: &mut [AgentModelDefinition], state_data: &Value) {
    let Some(active_model) = state_data.get("model") else {
        return;
    };
    let active_id = active_model
        .get("id")
        .or_else(|| active_model.get("modelId"))
        .and_then(Value::as_str);
    let active_provider = active_model.get("provider").and_then(Value::as_str);
    let Some(active_id) = active_id else {
        return;
    };
    let composed = active_provider.map(|p| format!("{p}/{active_id}"));
    for m in models {
        let model_id_meta = m.metadata.get("modelId").and_then(Value::as_str);
        let matches = m.id == active_id
            || composed.as_deref() == Some(m.id.as_str())
            || model_id_meta == Some(active_id);
        if matches {
            m.is_default = Some(true);
        }
    }
}

fn extract_pi_agent_end_outcome(msg: &Value) -> (bool, Option<String>) {
    let Some(messages) = msg.get("messages").and_then(Value::as_array) else {
        return (false, None);
    };
    for m in messages.iter().rev() {
        let role = m.get("role").and_then(Value::as_str).unwrap_or_default();
        if role != "assistant" {
            continue;
        }
        let stop_reason = m
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if stop_reason == "aborted" {
            return (true, None);
        }
        if stop_reason == "error" {
            let err_msg = m
                .get("errorMessage")
                .or_else(|| m.get("error"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| Some("Pi agent error".to_owned()));
            return (false, err_msg);
        }
        return (false, None);
    }
    (false, None)
}

#[derive(Debug)]
struct PiDiscoveredSession {
    session_id: String,
    path: String,
    cwd: Option<String>,
    timestamp: Option<String>,
    title: Option<String>,
    first_prompt_preview: Option<String>,
    last_prompt_preview: Option<String>,
}

fn resolve_pi_session_roots(env_map: &BTreeMap<String, String>) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let session_dir = env_map
        .get("PI_CODING_AGENT_SESSION_DIR")
        .cloned()
        .or_else(|| std::env::var("PI_CODING_AGENT_SESSION_DIR").ok());
    if let Some(dir) = session_dir
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir));
    }
    let agent_dir = env_map
        .get("PI_CODING_AGENT_DIR")
        .cloned()
        .or_else(|| std::env::var("PI_CODING_AGENT_DIR").ok());
    if let Some(dir) = agent_dir
        && !dir.trim().is_empty()
    {
        roots.push(PathBuf::from(dir).join("sessions"));
    }
    if let Some(home) = env_map
        .get("HOME")
        .cloned()
        .or_else(|| std::env::var("HOME").ok())
        .map(PathBuf::from)
    {
        roots.push(home.join(".pi").join("agent").join("sessions"));
    }
    roots
}

fn collect_pi_sessions_recursive(dir: &Path, out: &mut Vec<PiDiscoveredSession>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_pi_sessions_recursive(&path, out);
        } else if path.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("jsonl")
            && let Ok(parsed) = import_pi_session_jsonl(&path)
        {
            let mut timestamp = None;
            let mut title = None;
            let mut first_prompt = None;
            let mut last_prompt = None;
            for entry in &parsed.entries {
                if timestamp.is_none()
                    && entry.get("type").and_then(Value::as_str) == Some("session")
                {
                    timestamp = entry
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned);
                }
                if entry.get("type").and_then(Value::as_str) == Some("session_info")
                    && let Some(name) = entry.get("name").and_then(Value::as_str)
                    && !name.trim().is_empty()
                {
                    title = Some(name.trim().to_owned());
                }
                let msg = entry.get("message").unwrap_or(entry);
                if msg.get("role").and_then(Value::as_str) == Some("user") {
                    let text = msg
                        .get("content")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            msg.get("content").and_then(Value::as_array).map(|arr| {
                                arr.iter()
                                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            })
                        })
                        .or_else(|| msg.get("text").and_then(Value::as_str).map(ToOwned::to_owned));
                    if let Some(t) = text {
                        let trimmed = t.trim();
                        if !trimmed.is_empty() {
                            if first_prompt.is_none() {
                                first_prompt = Some(trimmed.chars().take(160).collect());
                            }
                            last_prompt = Some(trimmed.chars().take(160).collect());
                        }
                    }
                }
            }
            if timestamp.is_none()
                && let Ok(meta) = std::fs::metadata(&path)
                && let Ok(modified) = meta.modified()
            {
                let dt: chrono::DateTime<Utc> = modified.into();
                timestamp = Some(dt.to_rfc3339_opts(SecondsFormat::Millis, true));
            }
            if title.is_none() {
                title = first_prompt.clone();
            }
            out.push(PiDiscoveredSession {
                session_id: parsed.session_id,
                path: path.to_string_lossy().into_owned(),
                cwd: parsed.cwd,
                timestamp,
                title,
                first_prompt_preview: first_prompt,
                last_prompt_preview: last_prompt,
            });
        }
    }
}

#[cfg(test)]
mod pi_normalization_tests {
    use super::*;

    fn test_state() -> Arc<Mutex<PiSessionState>> {
        Arc::new(Mutex::new(PiSessionState {
            status: AgentStatus::Running,
            active_turn_id: Some("pi-turn-1".to_owned()),
            active_turn_gen: Some(1),
            model: Some("k3.2-flash".to_owned()),
            thinking: Some("medium".to_owned()),
            session_file: None,
            detected_mcp: PiMcpDetection {
                mcp_kind: PiMcpKind::None,
                detected_extensions: Vec::new(),
                has_builtin_mcp: false,
                has_pi_mcp_adapter: false,
            },
            model_image_caps: HashMap::new(),
            model_providers: HashMap::new(),
            pending_ui: HashMap::new(),
            streaming_thinking: HashMap::new(),
            streaming_text: HashMap::new(),
            active_tools: HashMap::new(),
        }))
    }

    #[test]
    fn normalizes_message_update_thinking_text_and_usage() {
        let state = test_state();
        let registry = PiExtensionRegistry::default_registry();
        let (tx, mut rx) = broadcast::channel(32);

        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "Plan " }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "thinking_delta", "contentIndex": 0, "delta": "step." }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "message_update",
                "assistantMessageEvent": { "type": "text_delta", "contentIndex": 1, "delta": "Hello!" },
                "usage": { "input": 100, "cacheRead": 50, "output": 20 }
            }),
        );

        let mut items = Vec::new();
        let mut usages = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            match ev {
                AgentStreamEvent::TimelineItem { item, identity, .. } => {
                    items.push((item, identity));
                }
                AgentStreamEvent::UsageUpdated {
                    input_tokens,
                    output_tokens,
                } => usages.push((input_tokens, output_tokens)),
                _ => {}
            }
        }
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].0["type"], "reasoning");
        assert_eq!(items[0].0["text"], "Plan ");
        assert_eq!(items[1].0["text"], "Plan step.");
        assert_eq!(items[0].1, items[1].1);
        assert_eq!(items[2].0["type"], "assistant_message");
        assert_eq!(items[2].0["text"], "Hello!");
        assert_eq!(usages, vec![(150, 20)]);
    }

    #[test]
    fn folds_tool_execution_start_and_end_under_same_identity() {
        let state = test_state();
        let registry = PiExtensionRegistry::default_registry();
        let (tx, mut rx) = broadcast::channel(32);

        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "tool_execution_start",
                "toolCallId": "call-42",
                "toolName": "read",
                "args": { "path": "src/main.rs" }
            }),
        );
        handle_pi_event(
            "sess-1",
            &registry,
            &state,
            &tx,
            &json!({
                "type": "tool_execution_end",
                "toolCallId": "call-42",
                "isError": false,
                "result": { "content": [{ "type": "text", "text": "fn main() {}" }] }
            }),
        );

        let first = rx.try_recv().unwrap();
        let second = rx.try_recv().unwrap();
        match (first, second) {
            (
                AgentStreamEvent::TimelineItem {
                    item: i1,
                    identity: id1,
                    ..
                },
                AgentStreamEvent::TimelineItem {
                    item: i2,
                    identity: id2,
                    ..
                },
            ) => {
                assert_eq!(id1, Some("pi-tool:call-42".to_owned()));
                assert_eq!(id2, id1);
                assert_eq!(i1["status"], "running");
                assert_eq!(i2["status"], "completed");
                assert_eq!(i2["name"], "read");
            }
            _ => panic!("expected two TimelineItem events"),
        }
    }

    #[test]
    fn parse_pi_models_populates_thinking_options_and_context_window() {
        let resp = json!({
            "data": {
                "models": [
                    {
                        "id": "k3.2-flash",
                        "label": "Kimi K3.2 Flash",
                        "provider": "kimi-coding",
                        "reasoning": true,
                        "contextWindow": 1000000
                    }
                ]
            }
        });
        let models = parse_pi_models(&resp);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "k3.2-flash");
        assert_eq!(models[0].thinking_options.len(), 6);
        assert_eq!(
            models[0].default_thinking_option_id.as_deref(),
            Some("medium")
        );
        assert_eq!(
            models[0].metadata.get("contextWindow"),
            Some(&json!(1000000))
        );
        assert_eq!(
            models[0].metadata.get("upstreamProvider"),
            Some(&json!("kimi-coding"))
        );
    }
}
