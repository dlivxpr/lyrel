use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::terminal::SshHost;

pub type OperationId = Uuid;

pub const MAX_DOCUMENT: usize = 1024 * 1024;
pub const BEST_EFFORT: &str = "Best effort for Lyrel clients sharing this writer. An independent remote writer may change the file between verification and replacement. Replacement follows symbolic links and preserves mode and ownership. Other hard links retain the old inode.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub len: u64,
    pub sha256: [u8; 32],
}

impl Version {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            sha256: Sha256::digest(bytes).into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Baseline {
    Version(Version),
    Missing,
    Overwrite,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Host {
    Runtime,
    Bare(SshHost),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub host: Host,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Request {
    SetSftpPolicy {
        host: SshHost,
        best_effort: bool,
    },
    Read(Target),
    Save {
        id: Uuid,
        target: Target,
        baseline: Baseline,
        bytes: Vec<u8>,
    },
    Reconcile {
        id: Uuid,
        target: Target,
    },
    Acknowledge {
        id: Uuid,
    },
    /// Recover a streamed receipt, comparing the file when the operation did
    /// not reach the Runtime or its acknowledgement already retired it.
    ReconcileStream {
        id: Uuid,
        target: Target,
        baseline: Baseline,
        candidate: Version,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Policy {
        best_effort: bool,
        disclosure: String,
    },
    Read {
        bytes: Option<Vec<u8>>,
    },
    Saved(Version),
    Conflict,
    /// A read found the original baseline. Submit a new operation to retry.
    Unchanged,
    Unresolved,
    Acknowledged,
}
