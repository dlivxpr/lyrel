//! Daemon filesystem domain: atomic writes, path resolution, directory sync/watch/suggestions,
//! file guards/observers/transfers, filesystem budgets, and Windows security helpers.

pub mod atomic_fs;
pub mod directory_suggestions;
pub mod directory_sync;
pub mod directory_watch;
pub mod file_guard;
pub mod file_observer;
pub mod file_transfer;
pub mod fs_budget;
pub mod fs_service;
pub mod paths;

#[cfg(windows)]
pub mod win_security;
