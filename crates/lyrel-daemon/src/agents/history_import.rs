//! External session history import orchestration delegating reduction to `ProviderClient`.

use std::path::PathBuf;

use serde_json::Value;

use super::manager::{AgentManager, now_iso};
use super::model::{AgentPersistenceHandle, AgentRecord, ImportedSessionHistory};
use crate::agent_timeline::{TimelineAppendInput, TimelineScope};

#[derive(Default)]
pub(super) struct ReplayedImportMetadata {
    pub(super) model: Option<String>,
    pub(super) thinking: Option<String>,
    pub(super) title: Option<String>,
}

impl AgentManager {
    pub(super) fn replay_native_history_on_import(
        &self,
        record: &AgentRecord,
        requested_handle: &str,
        canonical: Option<&AgentPersistenceHandle>,
        session_replay_items: &[Value],
    ) -> ReplayedImportMetadata {
        let scope = TimelineScope::root(&record.id);
        if self
            .timeline
            .all_rows(&scope)
            .is_ok_and(|rows| !rows.is_empty())
        {
            return ReplayedImportMetadata::default();
        }

        let provider = self.snapshots.get_provider(&record.provider);
        let history = if !session_replay_items.is_empty() {
            match provider {
                Some(p) => p.reduce_initial_replay_items(session_replay_items),
                None => crate::providers::history_common::reduce_session_initial_replay_items(
                    session_replay_items,
                ),
            }
        } else if let Some(p) = provider {
            let cred_dir = p.credentials_dir().map(PathBuf::from);
            p.import_session_history(requested_handle, canonical, cred_dir.as_deref())
        } else {
            ImportedSessionHistory::default()
        };

        for entry in history.entries {
            let _ = self.timeline.append(
                &scope,
                TimelineAppendInput {
                    provider: record.provider.clone(),
                    item: entry.item,
                    turn_id: entry.turn_id,
                    turn_trigger: entry.turn_trigger,
                    identity: entry.identity,
                    client_message_id: None,
                    timestamp: entry.timestamp.unwrap_or_else(now_iso),
                },
            );
        }

        ReplayedImportMetadata {
            model: history.model,
            thinking: history.thinking,
            title: history.title,
        }
    }
}
