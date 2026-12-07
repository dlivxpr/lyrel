//! GUI-free domain and helper modules shared by the daemon, the desktop, the
//! CLI and `lyrel-insights`.
//!
//! Pure, daemon-free modules now live in `lyrel-foundation::core` and are
//! re-exported here during the M4 expand-contract migration.

pub use lyrel_foundation::core::{
    POWERSHELL_ENVIRONMENT_SETTER, agent_history, agent_hooks, cli_agent, codename, config, git,
    gitignore, group_key, keychain, lsp, lyrel_skill, machine, pane_colors, pane_sidecar, paste,
    path_spelling, proc, program_resume, program_status, session, shell_quote, shells, ssh_profile,
    tab_view, web, window_state, worktree,
};

pub mod osc;
pub mod term_modes;
pub mod xtgettcap;
