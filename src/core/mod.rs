//! GUI-side core adapters and explicitly named shared core modules.

pub use lyrel_foundation::core::{
    agent_history, agent_hooks, cli_agent, git, group_key, machine, proc, shell_quote, shells,
    ssh_profile, worktree,
};

pub mod agent_prompt;
pub mod cli_install;
pub mod crash;
pub mod default_terminal;
pub mod explorer_context_menu;
pub mod keychain;
pub mod logfile;
pub mod osc;
pub mod update;
pub mod window_state;
