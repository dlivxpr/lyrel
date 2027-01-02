//! Daemon persistence and record storage: SQLite database/schema, daemon & project configs,
//! projects, workspaces, workspace labels, and PID lock files.

pub mod daemon_config;
pub mod database;
pub mod pid_lock;
pub mod project_config;
pub mod projects;
pub mod schema;
pub mod workspace_labels;
pub mod workspaces;
