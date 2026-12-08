//! L2 `Host` abstraction and concrete backends for Lyrel Next.
//!
//! `lyrel-host` re-exports the C-free [`Host`] contract from `lyrel-foundation`
//! and provides:
//! - [`local`]: full in-process [`LocalHost`] with read-only SQLite browsing,
//!   whole-host metrics, Lyrel component usage, disk scan, and LSP stdio process
//!   spawning (`StdioProcessHandle`).
//! - [`next_remote`]: [`NextRemoteHost`] over `lyrel-client` Next multiplexed
//!   RPC (`CONTROL`) and 16 KiB `BULK` streaming.
//! - [`sftp`]: bare-SSH [`SftpHost`] backed directly by `russh-sftp` / `lyrel-sftp`.
//! - [`sqlite`]: read-only `rusqlite` browsing engine.
//! - [`disk`], [`metrics`], [`lyrel_usage`]: platform samplers.

use std::sync::OnceLock;

pub use lyrel_foundation::host::*;

#[cfg(any(test, feature = "test-support"))]
pub mod conformance;

pub mod disk;
pub mod install;
pub mod local;
pub mod lyrel_usage;
pub mod metrics;
pub mod next_remote;
pub mod sftp;
pub mod sqlite;
pub mod ssh_forward;
#[cfg(feature = "remote-install")]
pub mod ssh_verify;

pub use next_remote::NextRemoteHost;
pub use sftp::{RusshSftpTransport, SftpDirEntry, SftpHost, SftpTransport};

/// Process-unique host sampler instance identifier (replaces legacy daemon
/// `server_instance()`).
pub fn host_instance() -> String {
    static INSTANCE: OnceLock<String> = OnceLock::new();
    INSTANCE
        .get_or_init(|| uuid::Uuid::new_v4().to_string())
        .clone()
}
