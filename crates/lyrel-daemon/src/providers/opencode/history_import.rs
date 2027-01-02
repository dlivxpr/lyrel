//! OpenCode session history replay reduction behind `ProviderClient`.

use serde_json::Value;

use crate::agents::ImportedSessionHistory;
use crate::providers::history_common::reduce_session_initial_replay_items;

/// Reduces initial replay items captured when attaching to an OpenCode session.
pub(crate) fn reduce_opencode_initial_replay_items(raw_items: &[Value]) -> ImportedSessionHistory {
    reduce_session_initial_replay_items(raw_items)
}
