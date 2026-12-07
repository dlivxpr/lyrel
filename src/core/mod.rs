//! GUI-side core adapters and explicitly named shared core modules.

pub use lyrel_foundation::core::shell_quote;

pub mod cli_install;
pub mod crash;
pub mod default_terminal;
pub mod explorer_context_menu;
pub mod keychain;
pub mod logfile;
pub mod update;
