//! GUI-side core adapters and explicitly named shared core modules.

#[allow(unused_imports)]
pub use lyrel_foundation::core::{
    agent_history, agent_hooks, cli_agent, git, group_key, machine, proc, shell_quote, shells,
    ssh_profile, window_state, worktree,
};

pub mod cli_install;
pub mod crash;
pub mod default_terminal;
pub mod explorer_context_menu;
pub mod keychain;
pub mod logfile;
pub mod runtime_client;
pub mod update;
