//! Consolidated WebSocket RPC transport layer: outbound backpressure queue, session loop,
//! handshake admission, top-level dispatcher, and per-domain RPC handlers.

pub mod access;
pub mod admission_handshake;
pub mod agent_event_forwarder;
pub mod agent_queue_heartbeat;
pub mod agents_lifecycle;
pub mod agents_turn_permissions;
pub mod authentication;
pub mod browser_daemon;
pub mod diff_fs;
pub mod dispatcher;
pub mod forge;
pub mod git_checkout;
pub mod hosts_hub;
pub mod mcp;
pub mod outbound_sender;
pub mod plugins;
pub mod projects;
pub mod providers_usage;
pub mod schedules;
pub mod session_loop;
pub mod terminals;
pub mod tunnels;
pub mod workflows;
pub mod workspace_archive_guard;
pub mod workspaces;

pub use crate::context::{OutboundSendError, ServerTimingConfig, SessionFrameSink};
pub use access::AccessCallerContext;
pub use hosts_hub::{
    DaemonHubSessionHandler, HostsRpcContext, execute_hub_agent_create, execute_hub_agent_validate,
    execute_hub_control,
};
pub use outbound_sender::{OutboundSender, default_server_features, now_epoch_ms};
pub use session_loop::handle_ws_connection;
pub(crate) use session_loop::{SessionInbound, run_routed_session_loop, run_session_loop};
pub(crate) use workspace_archive_guard::cleanup_workspace_handles_before_archive;
