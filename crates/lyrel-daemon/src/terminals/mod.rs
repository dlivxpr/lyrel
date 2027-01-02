//! Daemon terminal orchestration: detached worker IPC client, session & replay service,
//! terminal profiles, shell integration hooks, and activity tracking.

pub mod activity;
pub mod hooks;
pub mod profiles;
mod session_service;
mod worker_ipc_client;

pub use session_service::{
    CreateDaemonTerminalParams, DaemonTerminalInfo, ReplayStreamItem, ResizeOutcome,
    TerminalDaemonEvent, TerminalService, TerminalServiceConfig, TerminalServiceError,
    strip_ansi_sequences,
};
