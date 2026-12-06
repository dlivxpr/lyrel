//! Per-terminal `OSC 7501` Program Status projection for `lyrel-runtime`.
//!
//! Parses `OSC 7501` status updates (`key=value;...` or JSON) and capability
//! queries (`?`), maintains up to `MAX_RECORDS = 256` hierarchical records per
//! terminal instance with nearest-ancestor `app` inheritance and LRU eviction,
//! and projects `lyrel_wire::push::ProgramStatusSnapshot`.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use lyrel_wire::push::{BlockedKind, ProgramRecord, ProgramState, ProgramStatusSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const MAX_RECORDS: usize = 256;
const QUERY_REPLY: &[u8] =
    b"\x1b]7501;v=1;states=idle,working,done,blocked,error,clear;fields=id,state,kind,app,title,message,progress\x1b\\";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StoredRecord {
    state: ProgramState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<BlockedKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    progress: Option<u8>,
    updated: u64,
    semantic_version: u64,
    result_version: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct ProgramStatusStore {
    semantic_version: u64,
    result_version: u64,
    last_updated: u64,
    records: BTreeMap<String, StoredRecord>,
}

pub(crate) enum Osc7501Outcome {
    Ignored,
    QueryReply(Vec<u8>),
    Updated(ProgramStatusSnapshot),
}

enum ParsedAction {
    Query,
    Clear {
        id: String,
    },
    Set {
        id: String,
        state: ProgramState,
        kind: Option<BlockedKind>,
        app: Option<String>,
        title: Option<String>,
        message: Option<String>,
        progress: Option<u8>,
    },
}

impl ProgramStatusStore {
    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub(crate) fn snapshot(&self) -> ProgramStatusSnapshot {
        let records = self
            .records
            .iter()
            .map(|(id, rec)| ProgramRecord {
                id: id.clone(),
                state: rec.state,
                kind: rec.kind,
                app: self.effective_app(id),
                title: rec.title.clone(),
                message: rec.message.clone(),
                progress: rec.progress,
                updated: rec.updated,
                semantic_version: rec.semantic_version,
                result_version: rec.result_version,
            })
            .collect();
        ProgramStatusSnapshot {
            semantic_version: self.semantic_version,
            result_version: self.result_version,
            records,
        }
    }

    pub(crate) fn handle_osc7501(&mut self, body: &[u8]) -> Osc7501Outcome {
        let Ok(text) = std::str::from_utf8(body) else {
            return Osc7501Outcome::Ignored;
        };
        let Some(action) = parse_osc7501(text.trim()) else {
            return Osc7501Outcome::Ignored;
        };
        match action {
            ParsedAction::Query => Osc7501Outcome::QueryReply(QUERY_REPLY.to_vec()),
            ParsedAction::Clear { id } => {
                let changed = if id.is_empty() {
                    let had = !self.records.is_empty();
                    self.records.clear();
                    had
                } else {
                    let prefix = format!("{id}/");
                    let before = self.records.len();
                    self.records
                        .retain(|k, _| k != &id && !k.starts_with(&prefix));
                    self.records.len() != before
                };
                if changed {
                    self.semantic_version += 1;
                    Osc7501Outcome::Updated(self.snapshot())
                } else {
                    Osc7501Outcome::Ignored
                }
            }
            ParsedAction::Set {
                id,
                state,
                kind,
                app,
                title,
                message,
                progress,
            } => {
                let kind = if state == ProgramState::Blocked {
                    kind
                } else {
                    None
                };
                let progress = if matches!(state, ProgramState::Working | ProgramState::Blocked) {
                    progress.filter(|&p| p <= 100)
                } else {
                    None
                };
                let now = self.next_timestamp();
                let prev = self.records.get(&id);
                let result_changed = prev.map_or(
                    matches!(
                        state,
                        ProgramState::Done | ProgramState::Error | ProgramState::Blocked
                    ),
                    |old| {
                        (matches!(state, ProgramState::Done | ProgramState::Error)
                            && old.state != state)
                            || (state == ProgramState::Blocked
                                && (old.state != ProgramState::Blocked || old.kind != kind))
                    },
                );
                let semantic_changed = prev.map_or(true, |old| {
                    old.state != state
                        || old.kind != kind
                        || old.app != app
                        || old.title != title
                        || old.message != message
                        || old.progress != progress
                });
                if semantic_changed {
                    self.semantic_version += 1;
                }
                if result_changed {
                    self.result_version += 1;
                }
                let rec_sem = if semantic_changed {
                    self.semantic_version
                } else {
                    prev.map_or(self.semantic_version, |r| r.semantic_version)
                };
                let rec_res = if result_changed {
                    self.result_version
                } else {
                    prev.map_or(self.result_version, |r| r.result_version)
                };
                if !self.records.contains_key(&id) && self.records.len() >= MAX_RECORDS {
                    if let Some(oldest_key) = self
                        .records
                        .iter()
                        .min_by_key(|(_, rec)| rec.updated)
                        .map(|(k, _)| k.clone())
                    {
                        self.records.remove(&oldest_key);
                    }
                }
                self.records.insert(
                    id,
                    StoredRecord {
                        state,
                        kind,
                        app,
                        title,
                        message,
                        progress,
                        updated: now,
                        semantic_version: rec_sem,
                        result_version: rec_res,
                    },
                );
                Osc7501Outcome::Updated(self.snapshot())
            }
        }
    }

    fn effective_app(&self, id: &str) -> Option<String> {
        let mut cursor = Some(id);
        while let Some(path) = cursor {
            if let Some(app) = self.records.get(path).and_then(|rec| rec.app.as_ref()) {
                return Some(app.clone());
            }
            cursor = if path.is_empty() {
                None
            } else {
                match path.rfind('/') {
                    Some(idx) => Some(&path[..idx]),
                    None => Some(""),
                }
            };
        }
        None
    }

    fn next_timestamp(&mut self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let next = now.max(self.last_updated.saturating_add(1));
        self.last_updated = next;
        next
    }
}

fn parse_osc7501(text: &str) -> Option<ParsedAction> {
    if text == "?" {
        return Some(ParsedAction::Query);
    }
    if text.starts_with('{') {
        let val: Value = serde_json::from_str(text).ok()?;
        let obj = val.as_object()?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let state_str = obj.get("state").and_then(Value::as_str)?;
        if state_str == "clear" {
            return Some(ParsedAction::Clear { id });
        }
        let state = parse_state(state_str)?;
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .and_then(parse_blocked_kind);
        let app = obj
            .get("app")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let message = obj
            .get("message")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let progress = obj
            .get("progress")
            .and_then(Value::as_u64)
            .and_then(|v| u8::try_from(v).ok());
        return Some(ParsedAction::Set {
            id,
            state,
            kind,
            app,
            title,
            message,
            progress,
        });
    }

    let mut id = String::new();
    let mut state_str: Option<&str> = None;
    let mut kind: Option<BlockedKind> = None;
    let mut app: Option<String> = None;
    let mut title: Option<String> = None;
    let mut message: Option<String> = None;
    let mut progress: Option<u8> = None;

    for part in text.split(';') {
        if part.is_empty() {
            continue;
        }
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key {
            "id" => id = value.to_owned(),
            "state" | "s" => state_str = Some(value),
            "kind" => kind = parse_blocked_kind(value),
            "app" if !value.is_empty() => app = Some(value.to_owned()),
            "title" if !value.is_empty() => title = Some(value.to_owned()),
            "message" | "msg" if !value.is_empty() => message = Some(value.to_owned()),
            "progress" => progress = value.parse::<u8>().ok(),
            _ => {}
        }
    }

    let state_str = state_str?;
    if state_str == "clear" {
        return Some(ParsedAction::Clear { id });
    }
    let state = parse_state(state_str)?;
    Some(ParsedAction::Set {
        id,
        state,
        kind,
        app,
        title,
        message,
        progress,
    })
}

fn parse_state(s: &str) -> Option<ProgramState> {
    match s {
        "idle" => Some(ProgramState::Idle),
        "working" => Some(ProgramState::Working),
        "done" => Some(ProgramState::Done),
        "blocked" => Some(ProgramState::Blocked),
        "error" => Some(ProgramState::Error),
        _ => None,
    }
}

fn parse_blocked_kind(s: &str) -> Option<BlockedKind> {
    match s {
        "permission" => Some(BlockedKind::Permission),
        "question" => Some(BlockedKind::Question),
        "auth" => Some(BlockedKind::Auth),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projects_hierarchical_records_with_app_inheritance_and_clear() {
        let mut store = ProgramStatusStore::default();
        let Osc7501Outcome::Updated(snap1) =
            store.handle_osc7501(b"state=working;app=claude;title=Root;progress=25")
        else {
            panic!("expected Updated");
        };
        assert_eq!(snap1.records.len(), 1);
        assert_eq!(snap1.records[0].id, "");
        assert_eq!(snap1.records[0].app.as_deref(), Some("claude"));
        assert_eq!(snap1.records[0].progress, Some(25));

        let Osc7501Outcome::Updated(snap2) =
            store.handle_osc7501(b"id=sub/1;state=blocked;kind=permission;message=Approve write")
        else {
            panic!("expected Updated");
        };
        assert_eq!(snap2.records.len(), 2);
        let child = snap2.records.iter().find(|r| r.id == "sub/1").unwrap();
        assert_eq!(child.app.as_deref(), Some("claude"));
        assert_eq!(child.kind, Some(BlockedKind::Permission));
        assert_eq!(child.state, ProgramState::Blocked);

        let Osc7501Outcome::Updated(snap3) = store.handle_osc7501(b"id=sub/1;state=clear") else {
            panic!("expected Updated");
        };
        assert_eq!(snap3.records.len(), 1);
        assert_eq!(snap3.records[0].id, "");
    }
}
