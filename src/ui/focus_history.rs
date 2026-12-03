//! Client-local cross-pane focus history stack (`Navigate Back` / `Navigate Forward`).
//!
//! Kept strictly separate from the editor's per-tab caret jump history
//! (`src/ui/app/editor_navigation.rs`). Never persisted to or broadcast through
//! the daemon, and never triggers remote control takeover.

use gpui_kit::{App, EntityId, Global};
use lyrel_core::core::machine::TabId;
use lyrel_ui_base::session::WorkspaceId;

const MAX_ENTRIES: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FocusEntry {
    pub(crate) workspace: WorkspaceId,
    pub(crate) tab: TabId,
    pub(crate) leaf: EntityId,
    pub(crate) pane_id: Option<u64>,
}

impl FocusEntry {
    pub(crate) fn same_target(&self, other: &Self) -> bool {
        self.workspace == other.workspace
            && self.tab == other.tab
            && (self.leaf == other.leaf
                || (self.pane_id.is_some() && self.pane_id == other.pane_id))
    }
}

#[derive(Default)]
pub(crate) struct FocusHistory {
    entries: Vec<FocusEntry>,
    cursor: Option<usize>,
}

impl Global for FocusHistory {}

impl FocusHistory {
    /// Records a newly focused pane in the client-local history stack.
    ///
    /// Focusing the entry already at the cursor updates its metadata (e.g.
    /// once a pending pane lands with a daemon `pane_id`) without pushing a
    /// duplicate or truncating forward history.
    pub(crate) fn record(cx: &mut App, entry: FocusEntry) {
        let history = cx.default_global::<Self>();
        if let Some(idx) = history.cursor
            && let Some(current) = history.entries.get_mut(idx)
            && current.same_target(&entry)
        {
            current.leaf = entry.leaf;
            if entry.pane_id.is_some() {
                current.pane_id = entry.pane_id;
            }
            return;
        }
        if let Some(idx) = history.cursor {
            history.entries.truncate(idx + 1);
        }
        history.entries.push(entry);
        if history.entries.len() > MAX_ENTRIES {
            let excess = history.entries.len() - MAX_ENTRIES;
            history.entries.drain(0..excess);
        }
        history.cursor = Some(history.entries.len() - 1);
    }

    /// Follows a pending pane slot as it lands into a live `TerminalView` (or
    /// is replaced in place), keeping existing history entries pointing at the
    /// replacement slot.
    pub(crate) fn remap_leaf(cx: &mut App, old: EntityId, new: EntityId, pane_id: Option<u64>) {
        if !cx.has_global::<Self>() {
            return;
        }
        let history = cx.global_mut::<Self>();
        for entry in &mut history.entries {
            if entry.leaf == old {
                entry.leaf = new;
                if pane_id.is_some() {
                    entry.pane_id = pane_id;
                }
            }
        }
    }

    /// Steps backward (`forward == false`) or forward (`forward == true`) to
    /// the next live target that differs from the current cursor entry,
    /// pruning vanished or redundant adjacent entries along the way.
    pub(crate) fn step(
        cx: &mut App,
        forward: bool,
        mut is_live: impl FnMut(FocusEntry, &App) -> bool,
    ) -> Option<FocusEntry> {
        let mut history = std::mem::take(cx.default_global::<Self>());
        let result = history.step_inner(forward, |entry| is_live(entry, cx));
        *cx.default_global::<Self>() = history;
        result
    }

    fn step_inner(
        &mut self,
        forward: bool,
        mut is_live: impl FnMut(FocusEntry) -> bool,
    ) -> Option<FocusEntry> {
        let mut cursor = self.cursor?;
        if cursor >= self.entries.len() {
            return None;
        }
        let current = self.entries[cursor];

        if !forward {
            let mut idx = cursor;
            while idx > 0 {
                idx -= 1;
                let candidate = self.entries[idx];
                if !is_live(candidate) || candidate.same_target(&current) {
                    self.entries.remove(idx);
                    cursor -= 1;
                    continue;
                }
                self.cursor = Some(idx);
                return Some(candidate);
            }
            self.cursor = Some(cursor);
            None
        } else {
            let idx = cursor + 1;
            while idx < self.entries.len() {
                let candidate = self.entries[idx];
                if !is_live(candidate) || candidate.same_target(&current) {
                    self.entries.remove(idx);
                    continue;
                }
                self.cursor = Some(idx);
                return Some(candidate);
            }
            self.cursor = Some(cursor);
            None
        }
    }
}
