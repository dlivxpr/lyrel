//! Daemon automation domain: durable workflows, cron schedules, heartbeats,
//! auto-archive, managed background processes, triggers, and workspace scripts.

pub mod auto_archive;
pub mod heartbeat;
pub mod managed_processes;
pub mod schedules;
pub mod triggers;
pub mod workflows;
pub mod workspace_scripts;
