//! Daemon Git and Forge domain: checkout operations, worktrees, diffs, forge adapters,
//! Git CLI/metadata helpers, root watcher, workspace Git runtime, and worktree includes.

pub mod checkout_ops;
pub mod diff_service;
pub mod forge;
pub mod git_cli;
pub mod git_meta;
pub mod git_root_watcher;
pub mod workspace_git_runtime;
pub mod worktree_include;
pub mod worktrees;
