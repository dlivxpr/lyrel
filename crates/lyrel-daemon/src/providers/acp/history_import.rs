//! ACP session history replay reduction behind `ProviderClient`.

use serde_json::Value;

use crate::agents::ImportedSessionHistory;
use crate::providers::history_common::reduce_session_initial_replay_items;

/// Reduces initial replay items emitted when loading an ACP session.
pub(crate) fn reduce_acp_initial_replay_items(raw_items: &[Value]) -> ImportedSessionHistory {
    reduce_session_initial_replay_items(raw_items)
}
