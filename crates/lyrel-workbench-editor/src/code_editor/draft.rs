//! Client-wide code draft state. Each window projects it into an independent editor.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

use gpui_kit::component::input::{EditorState, Rope};
use gpui_kit::{
    App, AppContext as _, BorrowAppContext as _, Context, Entity, Global, Subscription, Window,
};
use lyrel_core::host::DocumentVersion;

use super::{
    BufferId, DiskConflict, EditorInput, Fingerprint, HostId, MTime, OpenFile, TextFormat,
};

#[derive(Hash, PartialEq, Eq)]
struct DocumentKey(HostId, PathBuf);

#[derive(Default)]
struct Drafts(HashMap<DocumentKey, Entity<Draft>>);
impl Global for Drafts {}

const UNDO_LIMIT: usize = 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
struct DiskState {
    saved: Fingerprint,
    format: TextFormat,
    version: Option<DocumentVersion>,
    mtime: Option<MTime>,
    conflict: Option<DiskConflict>,
    saving: bool,
    saving_changes: bool,
}

impl DiskState {
    fn from(file: &OpenFile) -> Self {
        Self {
            saved: file.saved,
            format: file.saved_format,
            version: file.disk_version,
            mtime: file.disk_mtime,
            conflict: file.conflict,
            saving: file.saving,
            saving_changes: file.saving_changes,
        }
    }

    fn apply(self, file: &mut OpenFile) {
        file.saved = self.saved;
        file.saved_format = self.format;
        file.disk_version = self.version;
        file.disk_mtime = self.mtime;
        file.conflict = self.conflict;
        file.saving = self.saving;
        file.saving_changes = self.saving_changes;
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Revision {
    text: Rope,
    format: TextFormat,
}

struct Draft {
    current: Revision,
    saved_text: Rope,
    undo: VecDeque<Revision>,
    redo: Vec<Revision>,
    disk: DiskState,
    path: PathBuf,
    dirty: bool,
    views: HashSet<BufferId>,
}

pub(super) struct DraftSnapshot {
    current: Revision,
    disk: DiskState,
    path: PathBuf,
    dirty: bool,
}

pub(super) struct DraftView {
    document: Entity<Draft>,
    _sync: Subscription,
}

pub(super) fn connect<E: 'static>(
    file: &mut OpenFile,
    window: &mut Window,
    cx: &mut Context<E>,
    sync: impl Fn(&mut E, BufferId, &DraftSnapshot, &mut Window, &mut Context<E>) + 'static,
) {
    let (EditorInput::Code(input), Some(format)) = (&file.input, file.format) else {
        return;
    };
    let id = file.id;
    let key = DocumentKey(file.host.id(), file.path.clone());
    let document = cx
        .default_global::<Drafts>()
        .0
        .get(&key)
        .cloned()
        .unwrap_or_else(|| {
            let current = Revision {
                text: input.read(cx).text().clone(),
                format,
            };
            let disk = DiskState::from(file);
            let path = file.path.clone();
            let document = cx.new(|_| Draft {
                saved_text: current.text.clone(),
                current,
                undo: VecDeque::new(),
                redo: Vec::new(),
                disk,
                path,
                dirty: false,
                views: HashSet::new(),
            });
            cx.update_global::<Drafts, _>(|drafts, _| drafts.0.insert(key, document.clone()));
            document
        });
    let observer = cx.observe_in(&document, window, move |editor, document, window, cx| {
        let shared = document.read(cx);
        let snapshot = shared.snapshot();
        sync(editor, id, &snapshot, window, cx);
    });
    let snapshot = document.update(cx, |draft, _| {
        draft.views.insert(id);
        draft.snapshot()
    });
    file.draft = Some(DraftView {
        document,
        _sync: observer,
    });
    apply(file, &snapshot, window, cx);
}

impl Draft {
    fn snapshot(&self) -> DraftSnapshot {
        DraftSnapshot {
            current: self.current.clone(),
            disk: self.disk,
            path: self.path.clone(),
            dirty: self.dirty,
        }
    }

    fn refresh_dirty(&mut self) {
        let text = &self.current.text;
        self.dirty = text.len() != self.disk.saved.len
            || Fingerprint::of_chunks(text.len(), text.chunks()) != self.disk.saved
            || self.current.format != self.disk.format;
    }
}

/// Returns whether the text changed in this presentation.
pub(super) fn apply(
    file: &mut OpenFile,
    draft: &DraftSnapshot,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    draft.disk.apply(file);
    file.dirty = draft.dirty;
    file.format = Some(draft.current.format);
    if file.path != draft.path {
        file.path = draft.path.clone();
    }
    let EditorInput::Code(input) = &file.input else {
        return false;
    };
    update_view(input, &draft.current.text, window, cx)
}

fn update_view(
    input: &Entity<EditorState>,
    text: &Rope,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let state = input.read(cx);
    if state.text() == text {
        return false;
    }
    let old = state.text().to_string();
    let new = text.to_string();
    let Some((start, old_end, new_end)) = super::differing_span(&old, &new) else {
        return false;
    };
    let selection = state.selected_range();
    let reversed = state.is_selection_reversed();
    let scroll = state.scroll_offset();
    let remap = |at| {
        if at <= start {
            at
        } else if at >= old_end {
            new_end + (at - old_end)
        } else {
            new_end
        }
    };
    EditorInput::Code(input.clone()).text().unwrap().replace(
        start..old_end,
        &new[start..new_end],
        window,
        cx,
    );
    input.update(cx, |state, cx| {
        state.set_selected_range_with_direction(
            remap(selection.start)..remap(selection.end),
            reversed,
            cx,
        );
        state.set_scroll_offset(scroll, cx);
    });
    true
}

pub(super) fn edit(file: &mut OpenFile, cx: &mut App) {
    let (Some(view), EditorInput::Code(input), Some(format)) =
        (&file.draft, &file.input, file.format)
    else {
        return;
    };
    if view.document.read(cx).current.text == *input.read(cx).text()
        && view.document.read(cx).current.format == format
    {
        return;
    }
    let next = Revision {
        text: input.read(cx).text().clone(),
        format,
    };
    view.document.update(cx, |draft, cx| {
        if draft.undo.len() == UNDO_LIMIT {
            draft.undo.pop_front();
        }
        draft
            .undo
            .push_back(std::mem::replace(&mut draft.current, next));
        draft.redo.clear();
        draft.refresh_dirty();
        cx.notify();
    });
}

pub(super) fn publish_disk(file: &OpenFile, cx: &mut App) {
    let Some(view) = file.draft.as_ref() else {
        return;
    };
    let disk = DiskState::from(file);
    let path = file.path.as_path();
    if view.document.read(cx).path != path {
        let old = DocumentKey(file.host.id(), view.document.read(cx).path.clone());
        let key = DocumentKey(file.host.id(), file.path.clone());
        cx.update_global::<Drafts, _>(|drafts, _| {
            drafts.0.remove(&old);
            drafts.0.insert(key, view.document.clone());
        });
    }
    view.document.update(cx, |draft, cx| {
        if draft.disk != disk || draft.path != path {
            draft.disk = disk;
            if draft.path != path {
                draft.path.clone_from(&file.path);
            }
            draft.refresh_dirty();
            cx.notify();
        }
    });
}

pub(super) fn note_saved(file: &OpenFile, submitted: Rope, cx: &mut App) {
    if let Some(view) = &file.draft {
        view.document
            .update(cx, |draft, _| draft.saved_text = submitted);
    }
    publish_disk(file, cx);
}

pub(super) fn discard(file: &OpenFile, cx: &mut App) {
    let Some(view) = &file.draft else { return };
    view.document.update(cx, |draft, cx| {
        draft.current = Revision {
            text: draft.saved_text.clone(),
            format: draft.disk.format,
        };
        draft.undo.clear();
        draft.redo.clear();
        draft.dirty = false;
        cx.notify();
    });
}

pub(super) fn is_open_elsewhere(file: &OpenFile, target: &std::path::Path, cx: &App) -> bool {
    cx.try_global::<Drafts>()
        .and_then(|drafts| {
            drafts
                .0
                .get(&DocumentKey(file.host.id(), target.to_path_buf()))
        })
        .is_some_and(|open| {
            file.draft
                .as_ref()
                .is_none_or(|view| view.document != *open)
        })
}

pub(super) fn history(file: &mut OpenFile, redo: bool, window: &mut Window, cx: &mut App) -> bool {
    let Some(view) = &file.draft else {
        return false;
    };
    let snapshot = view.document.update(cx, |draft, cx| {
        let revision = if redo {
            draft.redo.pop()
        } else {
            draft.undo.pop_back()
        }?;
        let previous = std::mem::replace(&mut draft.current, revision);
        if redo {
            draft.undo.push_back(previous);
        } else {
            draft.redo.push(previous);
        }
        draft.refresh_dirty();
        cx.notify();
        Some(draft.snapshot())
    });
    if let Some(snapshot) = snapshot {
        apply(file, &snapshot, window, cx);
    }
    true
}

pub(super) fn detach(file: &OpenFile, cx: &mut App) {
    let Some(view) = &file.draft else { return };
    let unused = view.document.update(cx, |draft, _| {
        draft.views.remove(&file.id);
        draft.views.is_empty() && !draft.dirty && !draft.disk.saving
    });
    if unused {
        let key = DocumentKey(file.host.id(), file.path.clone());
        cx.update_global::<Drafts, _>(|drafts, _| drafts.0.remove(&key));
    }
}
