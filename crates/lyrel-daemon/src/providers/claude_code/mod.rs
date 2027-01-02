//! Claude Code CLI (`stream-json` stdio control protocol) **Provider** adapter split into
//! provider, session, stream event translation, and history import.

pub mod history_import;
pub mod provider;
pub mod session;
pub mod stream_events;

pub use history_import::{
    ImportedClaudeMessage, ImportedClaudeSession, import_claude_project_jsonl,
    import_claude_projects_dir,
};
pub use provider::{
    CLAUDE_AGENT_SDK_VERSION_ENV, CLAUDE_CODE_ENTRYPOINT_ENV, CLAUDE_CONTROL_INIT_MCP_MIN_VERSION,
    CLAUDE_IMPORT_CHUNK_BYTES, CLAUDE_MODEL_DISCOVERY_EXIT_WAIT,
    CLAUDE_MODEL_DISCOVERY_HANDSHAKE_TIMEOUT, CLAUDE_PROVIDER_ID, CLAUDE_SESSION_EXIT_WAIT,
    CLAUDE_VERSION_PROBE_TIMEOUT, ClaudeCodeConfig, ClaudeCodeProvider, ClaudeMcpInjectionMode,
    ClaudeVersion, DEFAULT_CLAUDE_AGENT_SDK_VERSION, claude_mcp_injection_mode,
    parse_claude_version,
};
pub use session::ClaudeCodeSession;
