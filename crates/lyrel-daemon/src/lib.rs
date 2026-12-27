//! Pure-Rust Lyrel daemon runtime, storage engine, supervisor/worker IPC, and process governance.

pub mod access;
pub mod agent_manager;
pub mod agent_queue;
pub mod agent_timeline;
pub mod agent_types;
pub mod atomic_fs;
pub mod authorization;
pub mod database;
pub mod directory_suggestions;
pub mod directory_sync;
pub mod file_guard;
pub mod file_transfer;
pub mod heartbeat;
pub mod http_server;
pub mod ipc;
pub mod managed_processes;
pub mod mock_providers;
pub mod owned_subscriptions;
pub mod password_limiter;
pub mod paths;
pub mod pid_lock;
pub mod projects;
pub mod provider_snapshots;
pub mod proxy;
pub mod receipts;
pub mod schema;
pub mod supervisor;
pub mod workspace_labels;
pub mod workspaces;
pub mod ws_agent_rpc;
pub mod ws_transport;

#[cfg(windows)]
pub mod win_security;
