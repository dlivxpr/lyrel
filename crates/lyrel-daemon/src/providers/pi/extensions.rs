//! Pi extension registry, MCP detection, and system-prompt extension writer.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::provider::PiCommandInfo;
use super::stream_events::string_field;
use crate::agents::{AgentProviderError, ToolCallDetail};
use crate::atomic_fs::{ensure_private_dir, write_file_atomic};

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
