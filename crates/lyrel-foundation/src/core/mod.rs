//! GUI-free, daemon-free domain and helper modules shared across Lyrel crates.

pub mod agent_history;
pub mod agent_hooks;
pub mod cli_agent;
pub mod codename;
pub mod config;
pub mod git;
pub mod gitignore;
pub mod group_key;
pub mod keychain;
pub mod lsp;
pub mod lyrel_skill;
pub mod machine;
pub mod pane_colors;
pub mod pane_sidecar;
pub mod paste;
pub mod path_spelling;
pub mod proc;
pub mod program_resume;
pub mod program_status;
pub mod session;
pub mod shell_quote;
pub mod shells;
pub mod ssh_agent;
pub mod ssh_profile;
pub mod tab_view;
pub mod web;
pub mod window_state;
pub mod worktree;

/// Shared setter that distinguishes an empty process variable from an unset one.
#[doc(hidden)]
pub const POWERSHELL_ENVIRONMENT_SETTER: &str = include_str!("powershell_environment.ps1");
