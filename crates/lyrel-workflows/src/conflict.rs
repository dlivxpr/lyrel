//! Subject conflict resolution policies for concurrent workflow runs.

use serde::{Deserialize, Serialize};

/// Action taken when a workflow starts for a `subject.key` that already has an active run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectConflictPolicy {
    /// Deliver the incoming event to the existing active run.
    Signal,
    /// Enqueue the new run to start after the active run completes.
    Queue,
    /// Ignore the incoming trigger and return the existing active run.
    #[default]
    Ignore,
    /// Cancel the existing active run and start the new run immediately.
    CancelPrevious,
}
