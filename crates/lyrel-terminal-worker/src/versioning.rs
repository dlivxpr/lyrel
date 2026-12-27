//! Protocol version classification (`current`, `previous`, `obsolete`, `newer`) and
//! hard 2-worker cap enforcement per `$LYREL_HOME`.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    ERR_TERMINAL_WORKER_CAP_REACHED, ERR_TERMINAL_WORKER_INCOMPATIBLE, MAX_WORKERS_PER_HOME,
};

/// Classification of a worker's reported protocol version relative to the daemon's current `N`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VersionClass {
    /// `reported == N`: adopt and allow creating new terminals.
    Current,
    /// `reported == N - 1` (with `reported >= 1`): draining mode — keep old terminals,
    /// reject new terminal creation, and self-exit when the last terminal exits.
    Previous,
    /// `1 <= reported <= N - 2`: obsolete — shut down on startup.
    Obsolete,
    /// `reported > N` or invalid (`None` / `0`): incompatible — never adopt.
    Newer,
}

/// Action the daemon must take after classifying a discovered worker record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdoptionAction {
    /// Adopt worker and allow new terminal creation.
    AdoptAndAllowCreate,
    /// Adopt worker in draining mode (keep existing terminals, reject create, exit when empty).
    AdoptDraining,
    /// Shut down obsolete worker during startup.
    ShutdownOnStartup,
    /// Refuse adoption and surface `terminal_worker_incompatible`.
    RejectIncompatible {
        /// Always [`ERR_TERMINAL_WORKER_INCOMPATIBLE`].
        code: &'static str,
        /// Descriptive diagnostic message.
        message: String,
    },
}

/// Operational slot state for a record counted against the 2-worker cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkerSlotState {
    /// Reachable active worker with a classified protocol version.
    Active(VersionClass),
    /// Active record whose IPC socket could not be reached right now.
    Unreachable,
    /// Record exists but could not be parsed or classified.
    Unknown,
    /// External `closing-<recordId>.json` marker for an unconfirmed forced kill.
    Closing,
}

/// One non-retired worker record occupying a slot toward [`MAX_WORKERS_PER_HOME`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerInventoryEntry {
    /// Record file name inside `$LYREL_HOME/terminal-worker/records/`.
    pub file_name: String,
    /// Record ID when known.
    pub record_id: Option<String>,
    /// Worker PID when known.
    pub pid: Option<u32>,
    /// Slot state contributing to the 2-worker hard cap.
    pub state: WorkerSlotState,
}

/// Errors raised by version classification or 2-worker cap enforcement.
#[derive(Debug, Error)]
pub enum VersionError {
    /// Spawning another worker would exceed [`MAX_WORKERS_PER_HOME`] (`2`).
    #[error(
        "{ERR_TERMINAL_WORKER_CAP_REACHED}: {count} worker records already occupy $LYREL_HOME (limit {limit})"
    )]
    CapReached {
        /// Number of non-retired records (including unreachable, unknown, and `closing-*`).
        count: usize,
        /// Hard limit (`2`).
        limit: usize,
    },
    /// Worker reported a newer or invalid protocol version.
    #[error("{ERR_TERMINAL_WORKER_INCOMPATIBLE}: {message}")]
    Incompatible {
        /// Diagnostic message.
        message: String,
    },
}

impl VersionError {
    /// Returns the stable machine-readable error code for this error.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::CapReached { .. } => ERR_TERMINAL_WORKER_CAP_REACHED,
            Self::Incompatible { .. } => ERR_TERMINAL_WORKER_INCOMPATIBLE,
        }
    }
}

/// Classifies `reported` protocol version against `current` (`N`, starting at `v1`).
///
/// Rules:
/// - `None` or `Some(0)` -> [`VersionClass::Newer`] (invalid)
/// - `reported > current` -> [`VersionClass::Newer`]
/// - `reported == current` -> [`VersionClass::Current`]
/// - `reported == current - 1` -> [`VersionClass::Previous`] (draining)
/// - `reported <= current - 2` -> [`VersionClass::Obsolete`]
pub const fn classify_protocol_version(reported: Option<u32>, current: u32) -> VersionClass {
    match reported {
        None | Some(0) => VersionClass::Newer,
        Some(r) if r > current => VersionClass::Newer,
        Some(r) if r == current => VersionClass::Current,
        Some(r) if current >= 2 && r == current - 1 => VersionClass::Previous,
        Some(_) => VersionClass::Obsolete,
    }
}

/// Maps a [`VersionClass`] to its corresponding daemon adoption policy.
pub fn adoption_action(class: VersionClass, reported: Option<u32>, current: u32) -> AdoptionAction {
    match class {
        VersionClass::Current => AdoptionAction::AdoptAndAllowCreate,
        VersionClass::Previous => AdoptionAction::AdoptDraining,
        VersionClass::Obsolete => AdoptionAction::ShutdownOnStartup,
        VersionClass::Newer => AdoptionAction::RejectIncompatible {
            code: ERR_TERMINAL_WORKER_INCOMPATIBLE,
            message: match reported {
                Some(r) if r > current => {
                    format!("worker protocol version v{r} is newer than daemon v{current}")
                }
                Some(r) => format!("worker protocol version v{r} is invalid"),
                None => "worker protocol version is missing or invalid".to_owned(),
            },
        },
    }
}

/// Enforces the hard per-`$LYREL_HOME` worker cap (default `2`), counting active, draining,
/// unreachable, `unknown`, and `closing-*` records.
pub fn check_can_spawn_worker(
    entries: &[WorkerInventoryEntry],
    max_workers: usize,
) -> Result<(), VersionError> {
    let count = entries.len();
    if count >= max_workers {
        return Err(VersionError::CapReached {
            count,
            limit: max_workers,
        });
    }
    Ok(())
}

/// Convenience check using [`MAX_WORKERS_PER_HOME`] (`2`).
pub fn check_worker_cap(entries: &[WorkerInventoryEntry]) -> Result<(), VersionError> {
    check_can_spawn_worker(entries, MAX_WORKERS_PER_HOME)
}
