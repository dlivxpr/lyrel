//! Shared ndjson stdio ACP client, bounded line reader, permission ordering, terminal manager,
//! vendor quirks, live session state machine, and history replay reduction.

pub mod history_import;
pub mod ndjson_transport;
pub mod provider;
pub mod session;
pub mod terminal_manager;
pub mod vendor_quirks;
pub mod vendor_specs;

pub use ndjson_transport::{
    ACP_PROTOCOL_VERSION, DEFAULT_ACP_MAX_LINE_BYTES, DEFAULT_ACP_REQUEST_TIMEOUT,
    DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT,
};
pub(crate) use ndjson_transport::{IncomingRpcMessage, NdjsonRpcTransport};
pub use provider::AcpProvider;
pub use session::AcpSession;
pub use vendor_quirks::{is_relayed_subagent_tool_call_id, parse_antigravity_turn_error};
pub use vendor_specs::{
    AcpClientConfig, AcpConfigOption, AcpConfigSelectOption, AcpModelDiscoveryMode,
    AcpPermissionDecision, AcpProviderSpec, evaluate_acp_permission, parse_permission_options,
    select_unique_allow_option,
};
