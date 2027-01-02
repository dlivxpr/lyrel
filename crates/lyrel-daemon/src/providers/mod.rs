//! Pure-Rust coding agent **Provider** adapters and shared transports (zero Node.js).
//! - [`claude_code`]: Claude Code CLI (`stream-json` stdio control protocol)
//! - [`codex`]: Codex CLI (`codex app-server` line-delimited JSON-RPC stdio)
//! - [`opencode`]: OpenCode v1 & `v2 >= 2.0.10` direct provider + loopback tool bridge
//! - [`jsonl_rpc`]: Shared line-delimited JSONL stdio transport
//! - [`pi`]: Pi CLI (`pi --mode rpc`)
//! - [`omp`]: OMP CLI (`omp --mode rpc-ui`, default-disabled opt-in)
//! - [`acp`]: Shared ndjson stdio ACP client, bounded line reader, permission ordering
//! - [`acp_providers`]: Copilot, Cursor, Kimi, Kiro, Trae, 6 former built-in plugin ACP providers,
//!   and **Custom command providers** (`extends: "acp"`)
//! - [`muse_msp`]: Pure-Rust **Muse Code** MSP JSON-RPC 2.0 adapter (`muse serve`)

pub mod acp;
pub mod acp_providers;
pub mod claude_code;
pub mod codex;
pub mod history_common;
pub mod jsonl_rpc;
pub mod mock_providers;
pub mod muse_msp;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod provider_installation;
pub mod provider_instances;
pub mod provider_snapshots;

use std::sync::Arc;

use crate::agents::ProviderClient;
use crate::managed_processes::ManagedProcessLedger;
use crate::mcp_tools::LyrelToolCatalog;

pub use acp::{
    ACP_PROTOCOL_VERSION, AcpClientConfig, AcpConfigOption, AcpConfigSelectOption,
    AcpModelDiscoveryMode, AcpPermissionDecision, AcpProvider, AcpProviderSpec, AcpSession,
    DEFAULT_ACP_MAX_LINE_BYTES, DEFAULT_ACP_REQUEST_TIMEOUT, evaluate_acp_permission,
    parse_permission_options, select_unique_allow_option,
};
pub use acp_providers::{
    ANTIGRAVITY_PROVIDER_ID, COPILOT_PROVIDER_ID, CURSOR_PROVIDER_ID, CustomAcpProviderConfig,
    CustomAcpProviderError, DEFAULT_TRAE_INITIAL_COMMANDS_WAIT, FX_PROVIDER_ID, GOOSE_PROVIDER_ID,
    HERMES_PROVIDER_ID, HOPLITE_PROVIDER_ID, KIMI_PROVIDER_ID, KIRO_PROVIDER_ID,
    MISTRAL_VIBE_PROVIDER_ID, TRAE_PROVIDER_ID, antigravity_spec, build_custom_acp_provider,
    builtin_acp_providers, builtin_acp_specs, copilot_spec, cursor_spec, fx_spec, goose_spec,
    hermes_spec, hoplite_spec, kimi_spec, kiro_spec, mistral_vibe_spec, trae_spec,
};
pub use claude_code::{
    CLAUDE_AGENT_SDK_VERSION_ENV, CLAUDE_CODE_ENTRYPOINT_ENV, CLAUDE_CONTROL_INIT_MCP_MIN_VERSION,
    CLAUDE_IMPORT_CHUNK_BYTES, CLAUDE_MODEL_DISCOVERY_EXIT_WAIT,
    CLAUDE_MODEL_DISCOVERY_HANDSHAKE_TIMEOUT, CLAUDE_PROVIDER_ID, ClaudeCodeConfig,
    ClaudeCodeProvider, ClaudeCodeSession, ClaudeMcpInjectionMode, ClaudeVersion,
    DEFAULT_CLAUDE_AGENT_SDK_VERSION, ImportedClaudeMessage, ImportedClaudeSession,
    claude_mcp_injection_mode, import_claude_project_jsonl, import_claude_projects_dir,
    parse_claude_version,
};
pub use codex::{
    CODEX_FORCE_SHUTDOWN_TIMEOUT, CODEX_GRACEFUL_SHUTDOWN_TIMEOUT, CODEX_MAX_LINE_BYTES,
    CODEX_MODEL_PROVIDER_PREFIX, CODEX_PROVIDER_ID, CodexConfig, CodexEndpointConfig,
    CodexProvider, CodexSession, ImportedCodexItem, ImportedCodexSession, codex_model_provider_id,
    import_codex_rollout_jsonl,
};
pub use jsonl_rpc::{
    GracefulSignalScope, JsonlRpcConfig, JsonlRpcError, JsonlRpcEvent, JsonlRpcProcess,
    LedgerRegistration,
};
pub use muse_msp::{
    DEFAULT_MUSE_SCHEMA_FINGERPRINT, MUSE_CODE_PROVIDER_ID, MuseMspConfig, MuseMspProvider,
    MuseMspSession, MuseSessionSummary,
};
pub use omp::{OMP_DEFAULT_ENABLED, OMP_PROVIDER_ID, OmpConfig, OmpProvider};
pub use pi::{PI_PROVIDER_ID, PiConfig, PiExtensionRegistry, PiProvider};

/// Returns the built-in `JsonlRpcProcess`-backed providers: **Pi** (enabled by default)
/// and **OMP** (default-disabled opt-in built-in).
pub fn default_jsonl_rpc_providers(
    lyrel_home: &std::path::Path,
    ledger: Arc<ManagedProcessLedger>,
    tool_catalog: Arc<LyrelToolCatalog>,
) -> Vec<Arc<dyn ProviderClient>> {
    let pi_config = PiConfig {
        extensions_dir: Some(lyrel_home.join("runtime").join("pi-extensions")),
        images_dir: Some(lyrel_home.join("runtime").join("pi-images")),
        ledger: Some(Arc::clone(&ledger)),
        ..PiConfig::default()
    };
    let omp_config = OmpConfig {
        enabled: OMP_DEFAULT_ENABLED,
        sessions_dir: Some(lyrel_home.join("runtime").join("omp-sessions")),
        tool_catalog,
        ledger: Some(ledger),
        ..OmpConfig::default()
    };
    vec![
        Arc::new(PiProvider::new(pi_config)),
        Arc::new(OmpProvider::new(omp_config)),
    ]
}
