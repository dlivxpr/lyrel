//! Directory Sync with shared startup `generation` UUID, visibility-suffix isolation,
//! independent per-collection monotonic sequences, `256`-entry delta ring buffer, bounded
//! FIFO tombstone eviction (`max_tombstones = 5_000`), and unified `<prefix>.sync.*` helpers.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use lyrel_protocol::session::sync::{
    SyncCollectionDelta, SyncCollectionSnapshot, SyncCursor, SyncFallbackReason, SyncResponseMeta,
    SyncResponseMode, SyncResponsePayload, SyncUpdatePayload, VersionedItem, VersionedRemoval,
};
use serde::Serialize;
use serde_json::{Map, Value};
use uuid::Uuid;

/// Ring buffer length for fast delta catch-up across recent sequence numbers.
pub const RECENT_SEQUENCE_LIMIT: usize = 256;

/// Default maximum tombstones retained per collection before FIFO eviction.
pub const DEFAULT_MAX_TOMBSTONES: usize = 5_000;

/// Visibility scope controlling directory sync `generation` suffixes so cursors never cross scopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BackgroundVisibility {
    /// Excludes background agents and background workspaces (`""`).
    Exclude,
    /// Includes background items (`":background"`).
    Include,
    /// Includes background workspaces only (`":background-workspaces"`).
    Workspaces,
}

impl BackgroundVisibility {
    /// Returns the suffix appended to the daemon's shared startup `generation` UUID.
    pub const fn suffix(self) -> &'static str {
        match self {
            Self::Exclude => "",
            Self::Include => ":background",
            Self::Workspaces => ":background-workspaces",
        }
    }
}

/// One sequenced item value in a [`VersionedCollection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedValue<T> {
    /// Monotonic sequence number of this item version.
    pub seq: u64,
    /// Stored value payload.
    pub value: T,
}

/// One sequenced removal tombstone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SequencedRemoval {
    /// Removed item identifier.
    pub id: String,
    /// Monotonic sequence number of the removal.
    pub seq: u64,
}

/// Read result from a [`VersionedCollection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionRead<T> {
    /// `"snapshot"` or `"changes"`.
    pub mode: &'static str,
    /// Snapshot fallback reason (`"no_cursor"`, `"cursor_expired"`, or `"generation_changed"`).
    pub reason: Option<String>,
    /// Latest sequence number on the server.
    pub head_seq: u64,
    /// Upserted or full snapshot values sorted by ascending `seq`.
    pub values: Vec<SequencedValue<T>>,
    /// Removal tombstones since the caller's cursor.
    pub removals: Vec<SequencedRemoval>,
}

/// One published change from mutating a [`VersionedCollection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CollectionChange<T> {
    /// Item was inserted or changed.
    Upsert {
        /// New sequence number.
        seq: u64,
        /// Updated item value.
        value: T,
    },
    /// Item was removed and recorded as a tombstone.
    Remove {
        /// New sequence number.
        seq: u64,
        /// Removed item identifier.
        id: String,
    },
}

struct StoredValue<T> {
    seq: u64,
    fingerprint: String,
    value: T,
}

/// Latest-state sequencing container for one keyed collection with bounded FIFO tombstones
/// and a `256`-entry recent-sequence ring buffer.
pub struct VersionedCollection<T> {
    values_by_id: HashMap<String, StoredValue<T>>,
    tombstones_by_id: HashMap<String, u64>,
    tombstone_order: VecDeque<(String, u64)>,
    recent_ids: Vec<Option<String>>,
    get_id: Box<dyn Fn(&T) -> String + Send + Sync>,
    fingerprint: Box<dyn Fn(&T) -> String + Send + Sync>,
    max_tombstones: usize,
    expired_through_seq: u64,
    next_seq: u64,
}

impl<T> VersionedCollection<T>
where
    T: Clone + Serialize,
{
    /// Creates a collection with default `max_tombstones = 5_000` and JSON fingerprinting.
    pub fn new(get_id: impl Fn(&T) -> String + Send + Sync + 'static) -> Self {
        Self::with_max_tombstones(get_id, DEFAULT_MAX_TOMBSTONES)
    }

    /// Creates a collection with an explicit tombstone cap.
    pub fn with_max_tombstones(
        get_id: impl Fn(&T) -> String + Send + Sync + 'static,
        max_tombstones: usize,
    ) -> Self {
        Self {
            values_by_id: HashMap::new(),
            tombstones_by_id: HashMap::new(),
            tombstone_order: VecDeque::new(),
            recent_ids: vec![None; RECENT_SEQUENCE_LIMIT],
            get_id: Box::new(get_id),
            fingerprint: Box::new(|v| serde_json::to_string(v).unwrap_or_default()),
            max_tombstones,
            expired_through_seq: 0,
            next_seq: 0,
        }
    }

    /// Current head sequence number (starts at `0`, first mutation produces `1`).
    pub fn head_seq(&self) -> u64 {
        self.next_seq
    }

    /// Returns the sequence number currently associated with `id` (live value or tombstone).
    pub fn sequence_for(&self, id: &str) -> Option<u64> {
        self.values_by_id
            .get(id)
            .map(|e| e.seq)
            .or_else(|| self.tombstones_by_id.get(id).copied())
    }

    /// Upserts `value` if its serialized fingerprint changed; returns `None` when unchanged.
    pub fn replace(&mut self, value: T) -> Option<CollectionChange<T>> {
        let id = (self.get_id)(&value);
        let fp = (self.fingerprint)(&value);
        if self
            .values_by_id
            .get(&id)
            .is_some_and(|prev| prev.fingerprint == fp)
        {
            return None;
        }
        let seq = self.advance(&id);
        self.values_by_id.insert(
            id.clone(),
            StoredValue {
                seq,
                fingerprint: fp,
                value: value.clone(),
            },
        );
        self.tombstones_by_id.remove(&id);
        Some(CollectionChange::Upsert { seq, value })
    }

    /// Removes `id` and records a bounded FIFO tombstone if it existed as a live entry.
    pub fn remove(&mut self, id: &str) -> Option<CollectionChange<T>> {
        self.values_by_id.remove(id)?;
        let seq = self.advance(id);
        self.tombstones_by_id.insert(id.to_owned(), seq);
        self.tombstone_order.push_back((id.to_owned(), seq));
        self.trim_tombstones();
        Some(CollectionChange::Remove {
            seq,
            id: id.to_owned(),
        })
    }

    /// Reconciles the collection against a full snapshot of current live items.
    pub fn replace_all(&mut self, values: &[T]) -> Vec<CollectionChange<T>> {
        let mut retained = HashSet::with_capacity(values.len());
        let mut changes = Vec::new();
        for value in values {
            let id = (self.get_id)(value);
            retained.insert(id);
            if let Some(change) = self.replace(value.clone()) {
                changes.push(change);
            }
        }
        let to_remove: Vec<String> = self
            .values_by_id
            .keys()
            .filter(|id| !retained.contains(*id))
            .cloned()
            .collect();
        for id in to_remove {
            if let Some(change) = self.remove(&id) {
                changes.push(change);
            }
        }
        changes
    }

    /// Produces a full snapshot read with the given fallback reason.
    pub fn read_snapshot(&self, reason: impl Into<String>) -> CollectionRead<T> {
        CollectionRead {
            mode: "snapshot",
            reason: Some(reason.into()),
            head_seq: self.next_seq,
            values: self.values_after(0),
            removals: Vec::new(),
        }
    }

    /// Reads incremental changes strictly after `after_seq`, or falls back to a full snapshot
    /// if the cursor predates evicted tombstones or exceeds `head_seq`.
    pub fn read_after(&self, after_seq: u64) -> CollectionRead<T> {
        if after_seq < self.expired_through_seq || after_seq > self.next_seq {
            return self.read_snapshot("cursor_expired");
        }
        if self.next_seq - after_seq <= RECENT_SEQUENCE_LIMIT as u64 {
            let mut values = Vec::new();
            let mut removals = Vec::new();
            for seq in (after_seq + 1)..=self.next_seq {
                let slot = (seq as usize) % RECENT_SEQUENCE_LIMIT;
                let Some(id) = self.recent_ids[slot].as_deref() else {
                    continue;
                };
                if let Some(entry) = self.values_by_id.get(id)
                    && entry.seq == seq
                {
                    values.push(SequencedValue {
                        seq,
                        value: entry.value.clone(),
                    });
                } else if self.tombstones_by_id.get(id) == Some(&seq) {
                    removals.push(SequencedRemoval {
                        id: id.to_owned(),
                        seq,
                    });
                }
            }
            return CollectionRead {
                mode: "changes",
                reason: None,
                head_seq: self.next_seq,
                values,
                removals,
            };
        }

        let mut removals: Vec<SequencedRemoval> = self
            .tombstones_by_id
            .iter()
            .filter_map(|(id, &seq)| {
                if seq > after_seq {
                    Some(SequencedRemoval {
                        id: id.clone(),
                        seq,
                    })
                } else {
                    None
                }
            })
            .collect();
        removals.sort_by_key(|r| r.seq);

        CollectionRead {
            mode: "changes",
            reason: None,
            head_seq: self.next_seq,
            values: self.values_after(after_seq),
            removals,
        }
    }

    fn advance(&mut self, id: &str) -> u64 {
        self.next_seq = self.next_seq.saturating_add(1);
        let slot = (self.next_seq as usize) % RECENT_SEQUENCE_LIMIT;
        self.recent_ids[slot] = Some(id.to_owned());
        self.next_seq
    }

    fn values_after(&self, after_seq: u64) -> Vec<SequencedValue<T>> {
        let mut out: Vec<SequencedValue<T>> = self
            .values_by_id
            .values()
            .filter(|e| e.seq > after_seq)
            .map(|e| SequencedValue {
                seq: e.seq,
                value: e.value.clone(),
            })
            .collect();
        out.sort_by_key(|v| v.seq);
        out
    }

    fn trim_tombstones(&mut self) {
        while self.tombstones_by_id.len() > self.max_tombstones {
            let Some((oldest_id, oldest_seq)) = self.tombstone_order.pop_front() else {
                return;
            };
            if self.tombstones_by_id.get(&oldest_id) == Some(&oldest_seq) {
                self.tombstones_by_id.remove(&oldest_id);
                self.expired_through_seq = self.expired_through_seq.max(oldest_seq);
            }
        }
    }
}

/// Wire metadata returned alongside directory sync responses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectorySyncMeta {
    /// Generation UUID (with visibility suffix when applicable).
    pub generation: String,
    /// Latest monotonic sequence number for this collection.
    pub head_seq: u64,
    /// `"snapshot"` or `"changes"`.
    pub mode: &'static str,
    /// Fallback reason when `mode == "snapshot"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Removed item tombstones since cursor.
    pub removals: Vec<Value>,
}

/// Synchronized project list slice.
#[derive(Debug, Clone)]
pub struct SynchronizedProjects {
    /// Project JSON descriptors annotated with `syncSeq`.
    pub projects: Vec<Value>,
    /// Directory sync metadata.
    pub sync: DirectorySyncMeta,
}

/// Synchronized workspace list slice.
#[derive(Debug, Clone)]
pub struct SynchronizedWorkspaces {
    /// Workspace JSON descriptors annotated with `syncSeq`.
    pub entries: Vec<Value>,
    /// Directory sync metadata.
    pub sync: DirectorySyncMeta,
}

/// Synchronized agent list slice.
#[derive(Debug, Clone)]
pub struct SynchronizedAgents {
    /// Agent JSON descriptors annotated with `syncSeq`.
    pub entries: Vec<Value>,
    /// Directory sync metadata.
    pub sync: DirectorySyncMeta,
}

struct DirectorySyncInner {
    projects: VersionedCollection<Value>,
    workspaces: VersionedCollection<Value>,
    agents: VersionedCollection<Value>,
}

/// Daemon-global Directory Sync coordinator sharing one startup `generation` UUID
/// across `projects`, `workspaces`, and `agents`, each with independent monotonic `seq`.
pub struct DirectorySyncService {
    generation: String,
    inner: Mutex<DirectorySyncInner>,
}

impl DirectorySyncService {
    /// Creates a new [`DirectorySyncService`] with the given startup `generation`.
    pub fn new(generation: String) -> Self {
        Self {
            generation,
            inner: Mutex::new(DirectorySyncInner {
                projects: VersionedCollection::new(|v: &Value| {
                    v.get("projectId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                }),
                workspaces: VersionedCollection::new(|v: &Value| {
                    v.get("id")
                        .or_else(|| v.get("workspaceId"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                }),
                agents: VersionedCollection::new(|v: &Value| {
                    v.get("agent")
                        .and_then(|a| a.get("id"))
                        .or_else(|| v.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                }),
            }),
        }
    }

    /// Creates a new service with a freshly generated random UUID `generation`.
    pub fn new_random() -> Self {
        Self::new(Uuid::new_v4().to_string())
    }

    /// Returns the base startup `generation` UUID.
    pub fn base_generation(&self) -> &str {
        &self.generation
    }

    /// Returns the visibility-scoped generation string (`""`, `":background"`, `":background-workspaces"`).
    pub fn generation_for(&self, visibility: BackgroundVisibility) -> String {
        let suffix = visibility.suffix();
        if suffix.is_empty() {
            self.generation.clone()
        } else {
            format!("{}{}", self.generation, suffix)
        }
    }

    /// Reconciles and reads the `projects` collection against a client cursor.
    pub fn synchronize_projects(
        &self,
        snapshot: &[Value],
        cursor_generation: Option<&str>,
        after_seq: Option<u64>,
    ) -> SynchronizedProjects {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.projects.replace_all(snapshot);
        let expected_gen = self.generation_for(BackgroundVisibility::Exclude);
        let read = read_collection(&inner.projects, &expected_gen, cursor_generation, after_seq);
        SynchronizedProjects {
            projects: annotate_sync_seq(read.values),
            sync: to_meta(
                expected_gen,
                read.mode,
                read.reason,
                read.head_seq,
                read.removals,
            ),
        }
    }

    /// Reconciles and reads the `workspaces` collection under `visibility`.
    pub fn synchronize_workspaces(
        &self,
        snapshot: &[Value],
        cursor_generation: Option<&str>,
        after_seq: Option<u64>,
        visibility: BackgroundVisibility,
    ) -> SynchronizedWorkspaces {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.workspaces.replace_all(snapshot);
        let expected_gen = self.generation_for(visibility);
        let read = read_collection(
            &inner.workspaces,
            &expected_gen,
            cursor_generation,
            after_seq,
        );
        SynchronizedWorkspaces {
            entries: annotate_sync_seq(read.values),
            sync: to_meta(
                expected_gen,
                read.mode,
                read.reason,
                read.head_seq,
                read.removals,
            ),
        }
    }

    /// Reconciles and reads the `agents` collection under `visibility`.
    pub fn synchronize_agents(
        &self,
        snapshot: &[Value],
        cursor_generation: Option<&str>,
        after_seq: Option<u64>,
        visibility: BackgroundVisibility,
    ) -> SynchronizedAgents {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.agents.replace_all(snapshot);
        let expected_gen = self.generation_for(visibility);
        let read = read_collection(&inner.agents, &expected_gen, cursor_generation, after_seq);
        SynchronizedAgents {
            entries: annotate_sync_seq(read.values),
            sync: to_meta(
                expected_gen,
                read.mode,
                read.reason,
                read.head_seq,
                read.removals,
            ),
        }
    }

    /// Sequences a single project upsert or removal and returns `(generation, seq)`.
    pub fn sequence_project_change(
        &self,
        value: Option<Value>,
        removed_id: &str,
    ) -> Option<(String, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = match value {
            Some(v) => {
                inner.projects.replace(v)?;
                inner.projects.sequence_for(removed_id)?
            }
            None => {
                let change = inner.projects.remove(removed_id)?;
                match change {
                    CollectionChange::Remove { seq, .. } => seq,
                    CollectionChange::Upsert { seq, .. } => seq,
                }
            }
        };
        Some((self.generation.clone(), seq))
    }

    /// Sequences a single workspace upsert or removal and returns `(generation, seq)`.
    pub fn sequence_workspace_change(
        &self,
        value: Option<Value>,
        workspace_id: &str,
        visibility: BackgroundVisibility,
    ) -> Option<(String, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let seq = match value {
            Some(v) => {
                inner.workspaces.replace(v)?;
                inner.workspaces.sequence_for(workspace_id)?
            }
            None => match inner.workspaces.remove(workspace_id)? {
                CollectionChange::Remove { seq, .. } => seq,
                CollectionChange::Upsert { seq, .. } => seq,
            },
        };
        Some((self.generation_for(visibility), seq))
    }
}

fn read_collection<T: Clone + Serialize>(
    col: &VersionedCollection<T>,
    expected_gen: &str,
    cursor_gen: Option<&str>,
    after_seq: Option<u64>,
) -> CollectionRead<T> {
    match cursor_gen {
        None => col.read_snapshot("no_cursor"),
        Some(g) if g != expected_gen => col.read_snapshot("generation_changed"),
        Some(_) => match after_seq {
            None => col.read_snapshot("no_cursor"),
            Some(seq) => col.read_after(seq),
        },
    }
}

fn annotate_sync_seq(values: Vec<SequencedValue<Value>>) -> Vec<Value> {
    values
        .into_iter()
        .map(|sv| match sv.value {
            Value::Object(mut map) => {
                map.insert("syncSeq".to_owned(), Value::from(sv.seq));
                Value::Object(map)
            }
            other => {
                let mut map = Map::new();
                map.insert("value".to_owned(), other);
                map.insert("syncSeq".to_owned(), Value::from(sv.seq));
                Value::Object(map)
            }
        })
        .collect()
}

fn to_meta(
    generation: String,
    mode: &'static str,
    reason: Option<String>,
    head_seq: u64,
    removals: Vec<SequencedRemoval>,
) -> DirectorySyncMeta {
    DirectorySyncMeta {
        generation,
        head_seq,
        mode,
        reason,
        removals: removals
            .into_iter()
            .map(|r| serde_json::json!({ "id": r.id, "seq": r.seq }))
            .collect(),
    }
}

/// Unified `<prefix>.sync.{request,response}` + `.update` backing store reused by
/// `workspace.archive`, `agent.archive`, and `agent.queue`.
pub struct SyncCollectionService<M = Value> {
    epoch: String,
    meta: M,
    collection: VersionedCollection<Value>,
}

impl<M: Clone + Serialize> SyncCollectionService<M> {
    /// Creates a new unified sync collection with the given epoch and metadata.
    pub fn new(epoch: String, meta: M) -> Self {
        Self {
            epoch,
            meta,
            collection: VersionedCollection::new(|v: &Value| {
                v.get("id")
                    .or_else(|| v.get("workspaceId"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            }),
        }
    }

    /// Returns the active epoch identifier.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    /// Replaces the collection metadata (e.g. `AgentQueueMeta { held }`).
    pub fn set_meta(&mut self, meta: M) {
        self.meta = meta;
    }

    /// Replaces all items in this collection from an authoritative snapshot.
    pub fn replace_all(&mut self, items: &[Value]) {
        self.collection.replace_all(items);
    }

    /// Upserts a single item and returns a `.update` payload if it changed.
    pub fn replace(&mut self, value: Value) -> Option<SyncUpdatePayload<M>> {
        self.replace_with_subscription(value, None)
    }

    /// Upserts a single item and emits a `.update` payload tagged with `subscription_id`.
    pub fn replace_with_subscription(
        &mut self,
        value: Value,
        subscription_id: Option<String>,
    ) -> Option<SyncUpdatePayload<M>> {
        let prev_seq = self.collection.head_seq();
        let change = self.collection.replace(value)?;
        match change {
            CollectionChange::Upsert { seq, value } => Some(SyncUpdatePayload {
                subscription_id,
                epoch: self.epoch.clone(),
                prev_seq,
                seq,
                event: SyncCollectionDelta {
                    upserts: vec![VersionedItem { seq, value }],
                    removals: Vec::new(),
                    meta: Some(self.meta.clone()),
                },
            }),
            CollectionChange::Remove { .. } => None,
        }
    }

    /// Removes an item by ID and emits a `.update` payload if it existed.
    pub fn remove_with_update(
        &mut self,
        id: &str,
        subscription_id: Option<String>,
    ) -> Option<SyncUpdatePayload<M>> {
        let prev_seq = self.collection.head_seq();
        let change = self.collection.remove(id)?;
        match change {
            CollectionChange::Remove { seq, id } => Some(SyncUpdatePayload {
                subscription_id,
                epoch: self.epoch.clone(),
                prev_seq,
                seq,
                event: SyncCollectionDelta {
                    upserts: Vec::new(),
                    removals: vec![VersionedRemoval { id, seq }],
                    meta: Some(self.meta.clone()),
                },
            }),
            CollectionChange::Upsert { .. } => None,
        }
    }

    /// Builds a protocol-typed [`SyncResponsePayload`] matching `cursor`.
    pub fn sync_response(
        &self,
        request_id: String,
        cursor: Option<SyncCursor>,
        subscription_id: Option<String>,
    ) -> SyncResponsePayload<M> {
        let (mode, reason, read) = match cursor {
            None => (
                SyncResponseMode::Snapshot,
                Some(SyncFallbackReason::NoCursor),
                self.collection.read_snapshot("no_cursor"),
            ),
            Some(c) if c.epoch != self.epoch => (
                SyncResponseMode::Snapshot,
                Some(SyncFallbackReason::EpochChanged),
                self.collection.read_snapshot("epoch_changed"),
            ),
            Some(c) => {
                let r = self.collection.read_after(c.after_seq);
                if r.mode == "snapshot" {
                    (
                        SyncResponseMode::Snapshot,
                        Some(SyncFallbackReason::CursorExpired),
                        r,
                    )
                } else {
                    (SyncResponseMode::Changes, None, r)
                }
            }
        };

        let meta = SyncResponseMeta {
            mode,
            epoch: self.epoch.clone(),
            head_seq: read.head_seq,
            start_seq: Some(0),
            has_older: Some(false),
            has_newer: Some(false),
            reason,
        };

        match mode {
            SyncResponseMode::Snapshot => SyncResponsePayload {
                request_id,
                subscription_id,
                sync: Some(meta),
                snapshot: Some(SyncCollectionSnapshot {
                    items: read
                        .values
                        .into_iter()
                        .map(|v| VersionedItem {
                            seq: v.seq,
                            value: v.value,
                        })
                        .collect(),
                    meta: self.meta.clone(),
                }),
                delta: None,
                error: None,
            },
            SyncResponseMode::Changes => SyncResponsePayload {
                request_id,
                subscription_id,
                sync: Some(meta),
                snapshot: None,
                delta: Some(SyncCollectionDelta {
                    upserts: read
                        .values
                        .into_iter()
                        .map(|v| VersionedItem {
                            seq: v.seq,
                            value: v.value,
                        })
                        .collect(),
                    removals: read
                        .removals
                        .into_iter()
                        .map(|r| VersionedRemoval {
                            id: r.id,
                            seq: r.seq,
                        })
                        .collect(),
                    meta: Some(self.meta.clone()),
                }),
                error: None,
            },
        }
    }
}
