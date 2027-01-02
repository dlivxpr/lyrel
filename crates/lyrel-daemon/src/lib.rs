//! Pure-Rust Lyrel daemon runtime, storage engine, supervisor/worker IPC, and process governance.

pub mod access;
pub mod agents;
pub mod automation;
pub mod bootstrap;
pub mod browser_tools;
pub mod connectivity;
pub mod context;
pub mod diagnostics;
pub mod embedded_web;
pub mod fs;
pub mod git_forge;
pub mod http;
pub mod mcp;
pub mod mcp_tools;
pub mod notifications;
pub mod plugins;
pub mod providers;
pub mod speech;
pub mod storage;
pub mod supervisor;
pub mod terminals;
pub mod usage;
pub mod ws_rpc;

// Public crate-root module aliases preserving external compatibility for `lyrel-cli`,
// `ext/lyrel-native/tests/`, and `tests/integration/main.rs` without tightening visibility.
pub use access::{authorization, password_limiter, revocation};
pub use agents::{
    orchestration_skills, queue as agent_queue, skills as agent_skills,
    subscriptions as agent_subscriptions, timeline as agent_timeline,
};
pub use automation::{
    auto_archive, heartbeat, managed_processes, schedules, triggers,
    workflows as workflows_runtime, workspace_scripts,
};
pub use connectivity::{
    connected_hosts, hub_controller, ipc, network_tunnel, owned_subscriptions, proxy, receipts,
    relay_transport, tailscale_listeners, tunnels,
};
#[cfg(windows)]
pub use fs::win_security;
pub use fs::{
    atomic_fs, directory_suggestions, directory_sync, directory_watch, file_guard, file_observer,
    file_transfer, fs_budget, fs_service, paths,
};
pub use git_forge::{
    checkout_ops, diff_service, forge, git_cli, git_meta, git_root_watcher, workspace_git_runtime,
    worktree_include, worktrees,
};
pub use mcp::{mcp_oauth, mcp_server};
pub use providers::{
    mock_providers, provider_installation, provider_instances, provider_snapshots,
};
pub use storage::{
    daemon_config, database, pid_lock, project_config, projects, schema, workspace_labels,
    workspaces,
};
pub use terminals as terminal_service;
pub use terminals::{
    activity as terminal_activity, hooks as terminal_hooks, profiles as terminal_profiles,
};
