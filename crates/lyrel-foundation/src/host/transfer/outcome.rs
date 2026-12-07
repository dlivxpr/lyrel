//! Unified per-file transfer outcomes shared by bulk transport, remote
//! drag-and-drop (#571), and `lyrel cp` (#572).
//!
//! Outcomes never collapse uncertain or interrupted states into generic
//! success: only [`TransferOutcome::Completed`] indicates that the target is
//! durably in place and verified.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Per-file outcome for a bulk file transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransferOutcome {
    /// The file was transferred and durably committed at the destination.
    Completed,
    /// The transfer failed with a known error before commit.
    Failed,
    /// The transfer was cancelled by the caller before commit.
    Cancelled,
    /// The background transfer task disappeared without reporting a final state.
    TaskVanished,
    /// The transfer made no forward progress within its stall window.
    Stalled,
    /// The file was never started (for example, preflight failed or an earlier
    /// item stopped the batch).
    NotStarted,
    /// The commit/replace acknowledgement was lost (for example, link drop
    /// during commit); callers must verify the destination before retrying.
    ResultUnknown,
}

impl TransferOutcome {
    /// Returns `true` only for [`Self::Completed`]. Uncertain, stalled,
    /// vanished, or cancelled outcomes are never treated as success.
    pub const fn is_completed(self) -> bool {
        matches!(self, Self::Completed)
    }

    /// Returns `true` when the destination state is ambiguous and must be
    /// verified before retrying.
    pub const fn needs_verification(self) -> bool {
        matches!(self, Self::ResultUnknown)
    }

    /// Stable machine-readable label matching the `snake_case` wire/JSON form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::TaskVanished => "task_vanished",
            Self::Stalled => "stalled",
            Self::NotStarted => "not_started",
            Self::ResultUnknown => "result_unknown",
        }
    }
}

impl fmt::Display for TransferOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured per-file transfer record carrying the unified [`TransferOutcome`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTransferResult {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    pub outcome: TransferOutcome,
    pub bytes_transferred: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl FileTransferResult {
    pub fn completed(
        source: impl Into<String>,
        destination: Option<String>,
        bytes_transferred: u64,
        digest: Option<String>,
        etag: Option<String>,
    ) -> Self {
        Self {
            source: source.into(),
            destination,
            outcome: TransferOutcome::Completed,
            bytes_transferred,
            digest,
            etag,
            error: None,
        }
    }

    pub fn with_outcome(
        source: impl Into<String>,
        destination: Option<String>,
        outcome: TransferOutcome,
        bytes_transferred: u64,
        error: Option<String>,
    ) -> Self {
        Self {
            source: source.into(),
            destination,
            outcome,
            bytes_transferred,
            digest: None,
            etag: None,
            error,
        }
    }

    pub fn is_completed(&self) -> bool {
        self.outcome.is_completed()
    }
}

/// Summary across a batch of per-file transfers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchTransferSummary {
    pub files: Vec<FileTransferResult>,
}

impl BatchTransferSummary {
    pub fn new(files: Vec<FileTransferResult>) -> Self {
        Self { files }
    }

    /// `true` only when every file in the batch finished with
    /// [`TransferOutcome::Completed`]. An empty batch is not considered a
    /// completed transfer unless explicitly handled by the caller.
    pub fn all_completed(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(FileTransferResult::is_completed)
    }

    pub fn count(&self, outcome: TransferOutcome) -> usize {
        self.files.iter().filter(|f| f.outcome == outcome).count()
    }

    pub fn has_unknown(&self) -> bool {
        self.files.iter().any(|f| f.outcome.needs_verification())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transfer_outcome_is_distinct_and_only_completed_is_success() {
        let all = [
            (TransferOutcome::Completed, "completed", true, false),
            (TransferOutcome::Failed, "failed", false, false),
            (TransferOutcome::Cancelled, "cancelled", false, false),
            (TransferOutcome::TaskVanished, "task_vanished", false, false),
            (TransferOutcome::Stalled, "stalled", false, false),
            (TransferOutcome::NotStarted, "not_started", false, false),
            (
                TransferOutcome::ResultUnknown,
                "result_unknown",
                false,
                true,
            ),
        ];
        for (outcome, label, completed, unknown) in all {
            assert_eq!(outcome.as_str(), label);
            assert_eq!(outcome.to_string(), label);
            assert_eq!(outcome.is_completed(), completed);
            assert_eq!(outcome.needs_verification(), unknown);

            let json = serde_json::to_string(&outcome).unwrap();
            assert_eq!(json, format!("\"{label}\""));
            let back: TransferOutcome = serde_json::from_str(&json).unwrap();
            assert_eq!(back, outcome);
        }
    }

    #[test]
    fn batch_summary_never_collapses_non_completed_into_success() {
        let batch = BatchTransferSummary::new(vec![
            FileTransferResult::completed("a.txt", Some("/r/a.txt".into()), 10, None, None),
            FileTransferResult::with_outcome(
                "b.txt",
                Some("/r/b.txt".into()),
                TransferOutcome::ResultUnknown,
                10,
                Some("link dropped during commit".into()),
            ),
            FileTransferResult::with_outcome(
                "c.txt",
                Some("/r/c.txt".into()),
                TransferOutcome::NotStarted,
                0,
                None,
            ),
        ]);
        assert!(!batch.all_completed());
        assert!(batch.has_unknown());
        assert_eq!(batch.count(TransferOutcome::Completed), 1);
        assert_eq!(batch.count(TransferOutcome::ResultUnknown), 1);
        assert_eq!(batch.count(TransferOutcome::NotStarted), 1);
    }
}
