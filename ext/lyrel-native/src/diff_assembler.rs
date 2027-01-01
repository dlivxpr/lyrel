//! Binary `diff` frame (`0x40`–`0x42`) decoding & multi-batch reassembly plus reference-counted
//! `(serverId, cwd)` subscription multiplexing.
//!
//! Pure logic reusing [`lyrel_protocol::binary::diff`] directly — `wasm32`-clean with zero panics
//! and zero raw binary wire details leaked into TSX.

use std::collections::{BTreeMap, HashMap};

use lyrel_protocol::binary::diff::{
    DiffBegin, DiffBodies, DiffChange, DiffContentKind, DiffEnd, DiffEntry, DiffErrorCode,
    DiffFrame, DiffHighlightStyle, DiffLineKind, DiffStreamHunk, DiffStreamLine, decode_diff_frame,
};
use nsh_core::prelude::*;

/// One syntax-highlighted run measured in **UTF-16 code units**.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffHighlightRunDto {
    /// Highlight style name (e.g. `"keyword"`, `"string"`, `"none"`).
    pub style: String,
    /// Numeric wire style index (`0..=22`).
    pub style_code: u32,
    /// Run length in UTF-16 code units (`>= 1`).
    pub length: u32,
}

/// One unified diff line with optional UTF-16 highlight runs.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffLineDto {
    /// Line kind (`"context"`, `"add"`, `"remove"`, or `"header"`).
    pub kind: String,
    /// Line text content (strict UTF-8).
    pub content: String,
    /// Syntax highlight runs covering `content` in UTF-16 code units.
    pub runs: Vec<DiffHighlightRunDto>,
}

/// One unified diff hunk.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffHunkDto {
    /// Starting line number in the old file.
    pub old_start: u32,
    /// Number of lines from the old file.
    pub old_count: u32,
    /// Starting line number in the new file.
    pub new_start: u32,
    /// Number of lines from the new file.
    pub new_count: u32,
    /// Ordered lines in this hunk.
    pub lines: Vec<DiffLineDto>,
}

/// Changed file metadata summary inside a diff revision.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffEntryDto {
    /// Current repo-relative file path.
    pub path: String,
    /// Previous path when renamed.
    pub old_path: Option<String>,
    /// Change kind (`"added"`, `"modified"`, `"deleted"`, `"renamed"`).
    pub change: String,
    /// Content classification (`"text"` or `"binary"`).
    pub content: String,
    /// Count of added lines.
    pub additions: u32,
    /// Count of deleted lines.
    pub deletions: u32,
    /// Whether body hunks are present for this file (always `false` for binary entries).
    pub body: bool,
}

/// Reassembled diff body hunks for one file.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffFileBodyDto {
    /// Repo-relative file path.
    pub path: String,
    /// Unified diff hunks for this file.
    pub hunks: Vec<DiffHunkDto>,
}

/// Fully reassembled diff revision snapshot produced from `0x40`–`0x42` frames or RPC get.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffSnapshotDto {
    /// Multiplexed binary slot byte (`0` for non-streaming `checkout.diff.get` snapshots).
    pub slot: u32,
    /// Revision number of this snapshot.
    pub revision: u64,
    /// Base revision (`0` for full snapshots).
    pub base_revision: u64,
    /// Base commit SHA (empty string when absent).
    pub base_sha: String,
    /// Head commit SHA (empty string when absent).
    pub head_sha: String,
    /// Merge-base commit SHA (empty string when absent).
    pub merge_base_sha: String,
    /// Changed file metadata entries.
    pub entries: Vec<DiffEntryDto>,
    /// Streamed file hunk bodies.
    pub files: Vec<DiffFileBodyDto>,
    /// `true` when the overall diff exceeded size limits.
    pub diff_too_large: bool,
    /// Paths omitted from body streaming.
    pub omitted: Vec<String>,
    /// Structured error code if the revision ended with an error.
    pub error_code: Option<String>,
    /// Human-readable error message if the revision ended with an error.
    pub error_message: Option<String>,
}

/// Streamed diff update event delivered to `HostApi.onDiffEvent` listeners.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct DiffStreamEventDto {
    /// Owning client host ID.
    pub host_id: String,
    /// Authoritative daemon `serverId`.
    pub server_id: String,
    /// Directory path backing this diff surface.
    pub cwd: String,
    /// Compare aggregation key reported by the daemon.
    pub compare_key: String,
    /// Server-assigned subscription ID, when known.
    pub subscription_id: Option<String>,
    /// Reassembled diff revision snapshot.
    pub snapshot: DiffSnapshotDto,
}

/// Metadata associated with an active binary diff slot on one connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSlotMeta {
    /// Authoritative daemon `serverId`.
    pub server_id: String,
    /// Normalized working directory path.
    pub cwd: String,
    /// Daemon compare key.
    pub compare_key: String,
    /// Daemon subscription ID, if known.
    pub subscription_id: Option<String>,
}

struct InFlightRevision {
    begin: DiffBegin,
    files: BTreeMap<String, DiffFileBodyDto>,
}

struct SlotState {
    meta: DiffSlotMeta,
    in_flight: Option<InFlightRevision>,
    last_committed: Option<DiffSnapshotDto>,
}

/// Per-connection assembler decoding `0x40 Begin` / `0x41 Bodies` / `0x42 End` frames into
/// complete [`DiffSnapshotDto`] snapshots.
pub struct DiffStreamAssembler {
    host_id: String,
    slots: HashMap<u8, SlotState>,
}

impl DiffStreamAssembler {
    /// Creates an empty assembler bound to `host_id`.
    pub fn new(host_id: String) -> Self {
        Self {
            host_id,
            slots: HashMap::new(),
        }
    }

    /// Binds metadata for a daemon-allocated diff slot.
    pub fn register_slot(&mut self, slot: u8, meta: DiffSlotMeta) {
        self.slots.insert(
            slot,
            SlotState {
                meta,
                in_flight: None,
                last_committed: None,
            },
        );
    }

    /// Removes state for `slot` when unsubscribed.
    pub fn unregister_slot(&mut self, slot: u8) {
        self.slots.remove(&slot);
    }

    /// Returns the number of registered slots.
    pub fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Clears all active slots (e.g. on socket disconnect).
    pub fn clear(&mut self) {
        self.slots.clear();
    }

    /// Decodes a raw binary frame (`0x40`–`0x42`) and emits a complete event once `End` arrives.
    pub fn ingest_bytes(&mut self, bytes: &[u8]) -> Result<Option<DiffStreamEventDto>, String> {
        let frame =
            decode_diff_frame(bytes).map_err(|err| format!("invalid diff binary frame: {err}"))?;
        Ok(self.ingest_frame(frame))
    }

    /// Ingests an already-decoded [`DiffFrame`] and emits a [`DiffStreamEventDto`] on `End`.
    pub fn ingest_frame(&mut self, frame: DiffFrame) -> Option<DiffStreamEventDto> {
        match frame {
            DiffFrame::Begin(begin) => {
                let state = self.slots.get_mut(&begin.slot)?;
                if let Some(active) = &state.in_flight
                    && begin.revision < active.begin.revision
                {
                    return None;
                }
                if let Some(committed) = &state.last_committed
                    && begin.revision < committed.revision
                {
                    return None;
                }
                state.in_flight = Some(InFlightRevision {
                    begin,
                    files: BTreeMap::new(),
                });
                None
            }
            DiffFrame::Bodies(bodies) => {
                self.ingest_bodies(bodies);
                None
            }
            DiffFrame::End(end) => self.ingest_end(end),
        }
    }

    fn ingest_bodies(&mut self, bodies: DiffBodies) {
        let Some(state) = self.slots.get_mut(&bodies.slot) else {
            return;
        };
        let Some(active) = state.in_flight.as_mut() else {
            return;
        };
        if active.begin.revision != bodies.revision {
            return;
        }
        for file in bodies.files {
            let norm_path = normalize_rel_diff_path(&file.path);
            let dto = DiffFileBodyDto {
                path: norm_path.clone(),
                hunks: file.hunks.into_iter().map(convert_hunk).collect(),
            };
            active.files.insert(norm_path, dto);
        }
    }

    fn ingest_end(&mut self, end: DiffEnd) -> Option<DiffStreamEventDto> {
        let state = self.slots.get_mut(&end.slot)?;
        let active = state.in_flight.take()?;
        if active.begin.revision != end.revision {
            // Put back if a newer revision started while this stale End was in transit.
            if active.begin.revision > end.revision {
                state.in_flight = Some(active);
            }
            return None;
        }

        let begin = active.begin;
        let mut files_map = active.files;
        let normalized_omitted: Vec<String> = end
            .omitted
            .into_iter()
            .map(|p| normalize_rel_diff_path(&p))
            .collect();

        // Preserve unchanged bodies when the daemon sends an incremental revision referencing
        // our last committed snapshot.
        if begin.base_revision > 0
            && let Some(prev) = &state.last_committed
            && prev.revision == begin.base_revision
        {
            let prev_by_path: HashMap<String, &DiffFileBodyDto> = prev
                .files
                .iter()
                .map(|f| (normalize_rel_diff_path(&f.path), f))
                .collect();
            for entry in &begin.entries {
                let norm_entry_path = normalize_rel_diff_path(&entry.path);
                if entry.content == DiffContentKind::Text
                    && !entry.body
                    && !normalized_omitted.iter().any(|p| p == &norm_entry_path)
                    && !files_map.contains_key(&norm_entry_path)
                    && let Some(cached) = prev_by_path.get(&norm_entry_path)
                {
                    files_map.insert(norm_entry_path, (*cached).clone());
                }
            }
        }

        let entries: Vec<DiffEntryDto> = begin.entries.into_iter().map(convert_entry).collect();
        let files: Vec<DiffFileBodyDto> = files_map.into_values().collect();
        let (error_code, error_message) = match end.error {
            Some(err) => (Some(error_code_str(err.code).to_owned()), Some(err.message)),
            None => (None, None),
        };

        let snapshot = DiffSnapshotDto {
            slot: end.slot as u32,
            revision: end.revision,
            base_revision: begin.base_revision,
            base_sha: begin.base_sha,
            head_sha: begin.head_sha,
            merge_base_sha: begin.merge_base_sha,
            entries,
            files,
            diff_too_large: end.diff_too_large,
            omitted: normalized_omitted,
            error_code,
            error_message,
        };
        state.last_committed = Some(snapshot.clone());

        Some(DiffStreamEventDto {
            host_id: self.host_id.clone(),
            server_id: state.meta.server_id.clone(),
            cwd: state.meta.cwd.clone(),
            compare_key: state.meta.compare_key.clone(),
            subscription_id: state.meta.subscription_id.clone(),
            snapshot,
        })
    }
}

fn convert_entry(entry: DiffEntry) -> DiffEntryDto {
    DiffEntryDto {
        path: normalize_rel_diff_path(&entry.path),
        old_path: entry.old_path.map(|p| normalize_rel_diff_path(&p)),
        change: match entry.change {
            DiffChange::Added => "added",
            DiffChange::Modified => "modified",
            DiffChange::Deleted => "deleted",
            DiffChange::Renamed => "renamed",
        }
        .to_owned(),
        content: match entry.content {
            DiffContentKind::Text => "text",
            DiffContentKind::Binary => "binary",
        }
        .to_owned(),
        additions: entry.additions.min(u32::MAX as u64) as u32,
        deletions: entry.deletions.min(u32::MAX as u64) as u32,
        body: entry.body,
    }
}

fn convert_hunk(hunk: DiffStreamHunk) -> DiffHunkDto {
    DiffHunkDto {
        old_start: hunk.old_start.min(u32::MAX as u64) as u32,
        old_count: hunk.old_count.min(u32::MAX as u64) as u32,
        new_start: hunk.new_start.min(u32::MAX as u64) as u32,
        new_count: hunk.new_count.min(u32::MAX as u64) as u32,
        lines: hunk.lines.into_iter().map(convert_line).collect(),
    }
}

fn convert_line(line: DiffStreamLine) -> DiffLineDto {
    let runs = line
        .runs
        .unwrap_or_default()
        .into_iter()
        .map(|run| DiffHighlightRunDto {
            style: highlight_style_str(run.style).to_owned(),
            style_code: run.style as u32,
            length: run.length.min(u32::MAX as u64) as u32,
        })
        .collect();
    DiffLineDto {
        kind: match line.kind {
            DiffLineKind::Context => "context",
            DiffLineKind::Add => "add",
            DiffLineKind::Remove => "remove",
            DiffLineKind::Header => "header",
        }
        .to_owned(),
        content: line.content,
        runs,
    }
}

/// Maps a [`DiffHighlightStyle`] to its canonical lowercase token name.
pub const fn highlight_style_str(style: DiffHighlightStyle) -> &'static str {
    match style {
        DiffHighlightStyle::None => "none",
        DiffHighlightStyle::Keyword => "keyword",
        DiffHighlightStyle::Comment => "comment",
        DiffHighlightStyle::String => "string",
        DiffHighlightStyle::Number => "number",
        DiffHighlightStyle::Literal => "literal",
        DiffHighlightStyle::Function => "function",
        DiffHighlightStyle::Definition => "definition",
        DiffHighlightStyle::Class => "class",
        DiffHighlightStyle::Type => "type",
        DiffHighlightStyle::Tag => "tag",
        DiffHighlightStyle::Attribute => "attribute",
        DiffHighlightStyle::Property => "property",
        DiffHighlightStyle::Variable => "variable",
        DiffHighlightStyle::Operator => "operator",
        DiffHighlightStyle::Punctuation => "punctuation",
        DiffHighlightStyle::Regexp => "regexp",
        DiffHighlightStyle::Escape => "escape",
        DiffHighlightStyle::Meta => "meta",
        DiffHighlightStyle::Heading => "heading",
        DiffHighlightStyle::Link => "link",
        DiffHighlightStyle::DiffAddition => "diffAddition",
        DiffHighlightStyle::DiffDeletion => "diffDeletion",
    }
}

/// Maps a [`DiffErrorCode`] to its stable lowercase wire string.
pub const fn error_code_str(code: DiffErrorCode) -> &'static str {
    match code {
        DiffErrorCode::NotGitRepo => "not_git_repo",
        DiffErrorCode::RefNotFound => "ref_not_found",
        DiffErrorCode::InvalidCompare => "invalid_compare",
        DiffErrorCode::TooManySubscriptions => "too_many_subscriptions",
        DiffErrorCode::Unknown => "unknown",
    }
}

fn normalize_rel_diff_path(path: &str) -> String {
    let s = path.trim().replace('\\', "/");
    let mut cur = s
        .strip_prefix("//?/")
        .or_else(|| s.strip_prefix("//./"))
        .unwrap_or(&s);
    while let Some(rest) = cur.strip_prefix("./") {
        cur = rest;
    }
    while let Some(rest) = cur.strip_prefix('/') {
        cur = rest;
    }
    cur.to_owned()
}

/// Normalizes a working directory path consistently for `(serverId, cwd)` multiplexing.
pub fn normalize_dir_key_cwd(cwd: &str) -> String {
    let slashed = cwd.trim().replace('\\', "/");
    let mut s = if let Some(rest) = slashed.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/unc/") {
        format!("//{rest}")
    } else if let Some(rest) = slashed.strip_prefix("//?/") {
        rest.to_owned()
    } else if let Some(rest) = slashed.strip_prefix("//./") {
        rest.to_owned()
    } else {
        slashed
    };
    while s.len() > 1 && s.ends_with('/') {
        // Keep `"C:/"` intact on Windows drive roots.
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        s.replace_range(0..1, &s[0..1].to_ascii_lowercase());
    }
    s
}

/// Composite key enforcing `(serverId, cwd)` subscription multiplexing across sibling workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DirSubKey {
    /// Owning client host ID.
    pub host_id: String,
    /// Authoritative daemon `serverId`.
    pub server_id: String,
    /// Normalized directory path.
    pub cwd: String,
    /// Channel scope (e.g. `"diff:HEAD|WORKTREE"` or `"fs:src/lib.rs"`).
    pub scope: String,
}

impl DirSubKey {
    /// Constructs a normalized multiplexing key.
    pub fn new(host_id: &str, server_id: &str, cwd: &str, scope: &str) -> Self {
        Self {
            host_id: host_id.to_owned(),
            server_id: server_id.to_owned(),
            cwd: normalize_dir_key_cwd(cwd),
            scope: scope.to_owned(),
        }
    }
}

/// Outcome of acquiring a consumer reference on a multiplexed `(serverId, cwd)` subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuxAcquireOutcome {
    /// Existing active subscription was reused; caller must NOT open a second daemon RPC.
    Reuse {
        /// Daemon subscription ID if the initial subscribe already completed.
        subscription_id: Option<String>,
        /// Optional binary slot byte (for diff streams).
        slot: Option<u8>,
        /// Updated consumer reference count.
        refcount: usize,
    },
    /// First consumer for this key; caller should issue the underlying daemon subscribe RPC.
    NeedSubscribe {
        /// Updated consumer reference count (`1`).
        refcount: usize,
    },
}

/// Outcome of releasing a consumer reference on a multiplexed `(serverId, cwd)` subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MuxReleaseOutcome {
    /// Other consumers still hold this subscription; do NOT unsubscribe on the daemon.
    StillActive {
        /// Remaining consumer reference count (`>= 1`).
        refcount: usize,
    },
    /// Last consumer released; caller should unsubscribe on the daemon and free any local slot.
    NeedUnsubscribe {
        /// Daemon subscription ID to cancel, if assigned.
        subscription_id: Option<String>,
        /// Binary slot byte to unregister, if assigned.
        slot: Option<u8>,
    },
    /// Consumer or key was not registered.
    NotFound,
}

struct MuxEntry {
    consumers: std::collections::BTreeSet<String>,
    subscription_id: Option<String>,
    slot: Option<u8>,
}

/// Reference-counted subscription multiplexer keyed by `(host_id, server_id, cwd, scope)`.
#[derive(Default)]
pub struct DirSubscriptionMux {
    entries: HashMap<DirSubKey, MuxEntry>,
}

impl DirSubscriptionMux {
    /// Creates an empty multiplexer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires a reference for `consumer_id` (e.g. a `workspaceId`).
    pub fn acquire(&mut self, key: DirSubKey, consumer_id: &str) -> MuxAcquireOutcome {
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.consumers.insert(consumer_id.to_owned());
            return MuxAcquireOutcome::Reuse {
                subscription_id: entry.subscription_id.clone(),
                slot: entry.slot,
                refcount: entry.consumers.len(),
            };
        }
        let mut consumers = std::collections::BTreeSet::new();
        consumers.insert(consumer_id.to_owned());
        self.entries.insert(
            key,
            MuxEntry {
                consumers,
                subscription_id: None,
                slot: None,
            },
        );
        MuxAcquireOutcome::NeedSubscribe { refcount: 1 }
    }

    /// Records the daemon-assigned `subscription_id` and optional binary `slot` after subscribe.
    pub fn bind_server_subscription(
        &mut self,
        key: &DirSubKey,
        subscription_id: String,
        slot: Option<u8>,
    ) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.subscription_id = Some(subscription_id);
            entry.slot = slot;
        }
    }

    /// Releases a consumer reference; returns [`MuxReleaseOutcome::NeedUnsubscribe`] only when
    /// the last consumer detaches.
    pub fn release(&mut self, key: &DirSubKey, consumer_id: &str) -> MuxReleaseOutcome {
        let Some(entry) = self.entries.get_mut(key) else {
            return MuxReleaseOutcome::NotFound;
        };
        if !entry.consumers.remove(consumer_id) {
            return MuxReleaseOutcome::NotFound;
        }
        if !entry.consumers.is_empty() {
            return MuxReleaseOutcome::StillActive {
                refcount: entry.consumers.len(),
            };
        }
        let removed = self.entries.remove(key);
        MuxReleaseOutcome::NeedUnsubscribe {
            subscription_id: removed.as_ref().and_then(|e| e.subscription_id.clone()),
            slot: removed.and_then(|e| e.slot),
        }
    }

    /// Releases by daemon `subscription_id` when a caller only tracks the returned ID.
    pub fn release_by_subscription_id(
        &mut self,
        host_id: &str,
        subscription_id: &str,
        consumer_id: Option<&str>,
    ) -> MuxReleaseOutcome {
        let maybe_key = self
            .entries
            .iter()
            .find(|(k, e)| {
                k.host_id == host_id && e.subscription_id.as_deref() == Some(subscription_id)
            })
            .map(|(k, _)| k.clone());
        let Some(key) = maybe_key else {
            return MuxReleaseOutcome::NotFound;
        };
        if let Some(cid) = consumer_id {
            self.release(&key, cid)
        } else if let Some(removed) = self.entries.remove(&key) {
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: removed.subscription_id,
                slot: removed.slot,
            }
        } else {
            MuxReleaseOutcome::NotFound
        }
    }

    /// Returns the active consumer reference count for `key`.
    pub fn refcount(&self, key: &DirSubKey) -> usize {
        self.entries
            .get(key)
            .map(|e| e.consumers.len())
            .unwrap_or(0)
    }

    /// Removes all entries belonging to `host_id` (called on disconnect/removal).
    pub fn clear_host(&mut self, host_id: &str) -> Vec<(Option<String>, Option<u8>)> {
        let keys: Vec<DirSubKey> = self
            .entries
            .keys()
            .filter(|k| k.host_id == host_id)
            .cloned()
            .collect();
        let mut out = Vec::with_capacity(keys.len());
        for k in keys {
            if let Some(entry) = self.entries.remove(&k) {
                out.push((entry.subscription_id, entry.slot));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_protocol::binary::diff::{DiffBody, DiffError, DiffRun, encode_diff_frame};

    fn meta() -> DiffSlotMeta {
        DiffSlotMeta {
            server_id: "srv_1".to_owned(),
            cwd: "/repo".to_owned(),
            compare_key: "cmp_head_worktree".to_owned(),
            subscription_id: Some("sub_1".to_owned()),
        }
    }

    #[test]
    fn reassembles_multi_batch_utf16_runs_binary_omitted_and_diff_too_large() {
        let mut asm = DiffStreamAssembler::new("host_1".to_owned());
        asm.register_slot(7, meta());

        // Emoji `🚀` is 4 UTF-8 bytes but 2 UTF-16 code units.
        let line_text = "🚀 ok".to_owned();
        assert_eq!(line_text.encode_utf16().count(), 5);

        let begin = DiffFrame::Begin(DiffBegin {
            slot: 7,
            revision: 3,
            base_revision: 0,
            base_sha: "aaa111".to_owned(),
            head_sha: "bbb222".to_owned(),
            merge_base_sha: "ccc333".to_owned(),
            entries: vec![
                DiffEntry {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    change: DiffChange::Modified,
                    content: DiffContentKind::Text,
                    additions: 1,
                    deletions: 0,
                    body: true,
                },
                DiffEntry {
                    path: "src/b.rs".to_owned(),
                    old_path: Some("src/old_b.rs".to_owned()),
                    change: DiffChange::Renamed,
                    content: DiffContentKind::Text,
                    additions: 1,
                    deletions: 1,
                    body: true,
                },
                DiffEntry {
                    path: "assets/logo.png".to_owned(),
                    old_path: None,
                    change: DiffChange::Added,
                    content: DiffContentKind::Binary,
                    additions: 0,
                    deletions: 0,
                    body: false,
                },
                DiffEntry {
                    path: "dist/bundle.js".to_owned(),
                    old_path: None,
                    change: DiffChange::Modified,
                    content: DiffContentKind::Text,
                    additions: 5000,
                    deletions: 100,
                    body: false,
                },
            ],
        });
        let bodies_1 = DiffFrame::Bodies(DiffBodies {
            slot: 7,
            revision: 3,
            files: vec![DiffBody {
                path: "src/a.rs".to_owned(),
                hunks: vec![DiffStreamHunk {
                    old_start: 1,
                    old_count: 1,
                    new_start: 1,
                    new_count: 2,
                    lines: vec![DiffStreamLine {
                        kind: DiffLineKind::Add,
                        content: line_text,
                        runs: Some(vec![
                            DiffRun {
                                style: DiffHighlightStyle::String,
                                length: 2,
                            },
                            DiffRun {
                                style: DiffHighlightStyle::None,
                                length: 1,
                            },
                            DiffRun {
                                style: DiffHighlightStyle::Keyword,
                                length: 2,
                            },
                        ]),
                    }],
                }],
            }],
        });
        let bodies_2 = DiffFrame::Bodies(DiffBodies {
            slot: 7,
            revision: 3,
            files: vec![DiffBody {
                path: "src/b.rs".to_owned(),
                hunks: vec![DiffStreamHunk {
                    old_start: 10,
                    old_count: 1,
                    new_start: 10,
                    new_count: 1,
                    lines: vec![DiffStreamLine {
                        kind: DiffLineKind::Remove,
                        content: "old".to_owned(),
                        runs: None,
                    }],
                }],
            }],
        });
        let end = DiffFrame::End(DiffEnd {
            slot: 7,
            revision: 3,
            diff_too_large: true,
            omitted: vec!["dist/bundle.js".to_owned()],
            error: Some(DiffError {
                code: DiffErrorCode::RefNotFound,
                message: "partial".to_owned(),
            }),
        });

        let b0 = encode_diff_frame(&begin).expect("encode begin");
        let b1 = encode_diff_frame(&bodies_1).expect("encode batch 1");
        let b2 = encode_diff_frame(&bodies_2).expect("encode batch 2");
        let b3 = encode_diff_frame(&end).expect("encode end");

        assert!(asm.ingest_bytes(&b0).expect("begin").is_none());
        assert!(asm.ingest_bytes(&b1).expect("batch 1").is_none());
        assert!(asm.ingest_bytes(&b2).expect("batch 2").is_none());
        let ev = asm.ingest_bytes(&b3).expect("end").expect("snapshot");

        assert_eq!(ev.server_id, "srv_1");
        assert_eq!(ev.cwd, "/repo");
        assert_eq!(ev.snapshot.revision, 3);
        assert!(ev.snapshot.diff_too_large);
        assert_eq!(ev.snapshot.omitted, vec!["dist/bundle.js"]);
        assert_eq!(ev.snapshot.error_code.as_deref(), Some("ref_not_found"));
        assert_eq!(ev.snapshot.entries.len(), 4);
        assert_eq!(ev.snapshot.entries[2].content, "binary");
        assert!(!ev.snapshot.entries[2].body);
        assert_eq!(ev.snapshot.files.len(), 2);

        let a_line = &ev.snapshot.files[0].hunks[0].lines[0];
        assert_eq!(a_line.kind, "add");
        assert_eq!(a_line.runs.len(), 3);
        assert_eq!(a_line.runs[0].style, "string");
        assert_eq!(a_line.runs[0].length, 2);
        assert_eq!(a_line.runs[2].style, "keyword");
        assert_eq!(a_line.runs[2].length, 2);
    }

    #[test]
    fn incremental_revision_preserves_unchanged_bodies_and_ignores_stale_revision() {
        let mut asm = DiffStreamAssembler::new("h1".to_owned());
        asm.register_slot(2, meta());

        // Commit rev 1 with src/a.rs body.
        assert!(
            asm.ingest_frame(DiffFrame::Begin(DiffBegin {
                slot: 2,
                revision: 1,
                base_revision: 0,
                base_sha: "a".to_owned(),
                head_sha: "b".to_owned(),
                merge_base_sha: "a".to_owned(),
                entries: vec![DiffEntry {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    change: DiffChange::Modified,
                    content: DiffContentKind::Text,
                    additions: 1,
                    deletions: 0,
                    body: true,
                }],
            }))
            .is_none()
        );
        assert!(
            asm.ingest_frame(DiffFrame::Bodies(DiffBodies {
                slot: 2,
                revision: 1,
                files: vec![DiffBody {
                    path: "src/a.rs".to_owned(),
                    hunks: vec![],
                }],
            }))
            .is_none()
        );
        let ev1 = asm
            .ingest_frame(DiffFrame::End(DiffEnd {
                slot: 2,
                revision: 1,
                diff_too_large: false,
                omitted: vec![],
                error: None,
            }))
            .expect("rev 1");
        assert_eq!(ev1.snapshot.files.len(), 1);

        // Stale revision 0 must be ignored.
        assert!(
            asm.ingest_frame(DiffFrame::Begin(DiffBegin {
                slot: 2,
                revision: 0,
                base_revision: 0,
                base_sha: "".to_owned(),
                head_sha: "".to_owned(),
                merge_base_sha: "".to_owned(),
                entries: vec![],
            }))
            .is_none()
        );

        // Incremental rev 2 referencing base_revision = 1 carries src/a.rs body forward.
        assert!(
            asm.ingest_frame(DiffFrame::Begin(DiffBegin {
                slot: 2,
                revision: 2,
                base_revision: 1,
                base_sha: "a".to_owned(),
                head_sha: "c".to_owned(),
                merge_base_sha: "a".to_owned(),
                entries: vec![DiffEntry {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    change: DiffChange::Modified,
                    content: DiffContentKind::Text,
                    additions: 1,
                    deletions: 0,
                    body: false,
                }],
            }))
            .is_none()
        );
        let ev2 = asm
            .ingest_frame(DiffFrame::End(DiffEnd {
                slot: 2,
                revision: 2,
                diff_too_large: false,
                omitted: vec![],
                error: None,
            }))
            .expect("rev 2");
        assert_eq!(ev2.snapshot.files.len(), 1);
        assert_eq!(ev2.snapshot.files[0].path, "src/a.rs");
    }

    #[test]
    fn dir_subscription_mux_refcounts_sibling_workspaces() {
        let mut mux = DirSubscriptionMux::new();
        let key_a = DirSubKey::new("h1", "srv_1", "C:\\Repo\\", "diff:HEAD|WORKTREE");
        let key_b = DirSubKey::new("h1", "srv_1", "c:/Repo", "diff:HEAD|WORKTREE");
        assert_eq!(key_a, key_b);
        // POSIX case-sensitive paths stay distinct.
        assert_ne!(
            DirSubKey::new("h1", "srv_1", "/Repo", "diff:HEAD|WORKTREE"),
            DirSubKey::new("h1", "srv_1", "/repo", "diff:HEAD|WORKTREE"),
        );

        assert_eq!(
            mux.acquire(key_a.clone(), "ws_1"),
            MuxAcquireOutcome::NeedSubscribe { refcount: 1 }
        );
        mux.bind_server_subscription(&key_a, "sub_shared".to_owned(), Some(4));

        assert_eq!(
            mux.acquire(key_b.clone(), "ws_2"),
            MuxAcquireOutcome::Reuse {
                subscription_id: Some("sub_shared".to_owned()),
                slot: Some(4),
                refcount: 2,
            }
        );
        assert_eq!(mux.refcount(&key_a), 2);

        // Duplicate acquire by same workspace stays idempotent at refcount 2.
        assert_eq!(
            mux.acquire(key_a.clone(), "ws_1"),
            MuxAcquireOutcome::Reuse {
                subscription_id: Some("sub_shared".to_owned()),
                slot: Some(4),
                refcount: 2,
            }
        );

        // First workspace unsubscribes -> daemon subscription MUST stay alive.
        assert_eq!(
            mux.release(&key_a, "ws_1"),
            MuxReleaseOutcome::StillActive { refcount: 1 }
        );

        // Second workspace unsubscribes -> daemon subscription MUST be torn down.
        assert_eq!(
            mux.release(&key_b, "ws_2"),
            MuxReleaseOutcome::NeedUnsubscribe {
                subscription_id: Some("sub_shared".to_owned()),
                slot: Some(4),
            }
        );
        assert_eq!(mux.refcount(&key_a), 0);
    }

    #[test]
    fn windows_verbatim_cwd_and_multi_hunk_utf16_assembly() {
        assert_eq!(
            normalize_dir_key_cwd(r"\\?\C:\Users\Dev\Repo\"),
            "c:/Users/Dev/Repo"
        );
        assert_eq!(
            normalize_dir_key_cwd(r"\\?\UNC\server\share\repo\"),
            "//server/share/repo"
        );

        let mut asm = DiffStreamAssembler::new("h_win".to_owned());
        asm.register_slot(9, meta());

        let header_line = "@@ -1,3 +1,4 @@ fn greet()".to_owned();
        let ctx_line = "let prefix = \"中文\";".to_owned();
        let add_line = "let rocket = \"🚀\";".to_owned();
        let hunk2_line = "return true;".to_owned();

        assert!(
            asm.ingest_frame(DiffFrame::Begin(DiffBegin {
                slot: 9,
                revision: 5,
                base_revision: 0,
                base_sha: "111".to_owned(),
                head_sha: "222".to_owned(),
                merge_base_sha: "000".to_owned(),
                entries: vec![DiffEntry {
                    path: r"src\lib.rs".to_owned(),
                    old_path: None,
                    change: DiffChange::Modified,
                    content: DiffContentKind::Text,
                    additions: 2,
                    deletions: 0,
                    body: true,
                }],
            }))
            .is_none()
        );
        assert!(
            asm.ingest_frame(DiffFrame::Bodies(DiffBodies {
                slot: 9,
                revision: 5,
                files: vec![DiffBody {
                    path: r"src\lib.rs".to_owned(),
                    hunks: vec![
                        DiffStreamHunk {
                            old_start: 1,
                            old_count: 3,
                            new_start: 1,
                            new_count: 4,
                            lines: vec![
                                DiffStreamLine {
                                    kind: DiffLineKind::Header,
                                    content: header_line.clone(),
                                    runs: Some(vec![DiffRun {
                                        style: DiffHighlightStyle::Meta,
                                        length: header_line.encode_utf16().count() as u64,
                                    }]),
                                },
                                DiffStreamLine {
                                    kind: DiffLineKind::Context,
                                    content: ctx_line.clone(),
                                    runs: Some(vec![
                                        DiffRun {
                                            style: DiffHighlightStyle::Keyword,
                                            length: 3,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::None,
                                            length: 10,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::String,
                                            length: 4,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::Punctuation,
                                            length: 1,
                                        },
                                    ]),
                                },
                                DiffStreamLine {
                                    kind: DiffLineKind::Add,
                                    content: add_line.clone(),
                                    runs: Some(vec![
                                        DiffRun {
                                            style: DiffHighlightStyle::Keyword,
                                            length: 3,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::None,
                                            length: 10,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::String,
                                            length: 4,
                                        },
                                        DiffRun {
                                            style: DiffHighlightStyle::Punctuation,
                                            length: 1,
                                        },
                                    ]),
                                },
                            ],
                        },
                        DiffStreamHunk {
                            old_start: 42,
                            old_count: 1,
                            new_start: 43,
                            new_count: 2,
                            lines: vec![DiffStreamLine {
                                kind: DiffLineKind::Add,
                                content: hunk2_line.clone(),
                                runs: Some(vec![
                                    DiffRun {
                                        style: DiffHighlightStyle::Keyword,
                                        length: 6,
                                    },
                                    DiffRun {
                                        style: DiffHighlightStyle::None,
                                        length: 1,
                                    },
                                    DiffRun {
                                        style: DiffHighlightStyle::Literal,
                                        length: 4,
                                    },
                                    DiffRun {
                                        style: DiffHighlightStyle::Punctuation,
                                        length: 1,
                                    },
                                ]),
                            }],
                        },
                    ],
                }],
            }))
            .is_none()
        );
        let ev = asm
            .ingest_frame(DiffFrame::End(DiffEnd {
                slot: 9,
                revision: 5,
                diff_too_large: false,
                omitted: vec![],
                error: None,
            }))
            .expect("rev 5");

        assert_eq!(ev.snapshot.entries[0].path, "src/lib.rs");
        assert_eq!(ev.snapshot.files[0].path, "src/lib.rs");
        let hunks = &ev.snapshot.files[0].hunks;
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].lines[0].kind, "header");
        assert_eq!(hunks[0].lines[1].kind, "context");
        assert_eq!(hunks[0].lines[2].kind, "add");
        assert_eq!(hunks[1].old_start, 42);
        assert_eq!(hunks[1].new_start, 43);

        for h in hunks {
            for l in &h.lines {
                let sum: u32 = l.runs.iter().map(|r| r.length).sum();
                assert_eq!(sum as usize, l.content.encode_utf16().count());
            }
        }
    }
}
