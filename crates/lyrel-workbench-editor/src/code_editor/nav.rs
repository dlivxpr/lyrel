//! Getting around the editor: back and forward through where the caret has
//! been, Go to Symbol, and the breadcrumbs over the text.
//!
//! **History.** Every jump — Go to File, Go to Line, Go to Symbol, a file link
//! clicked in the grid, a definition a language server found, a click far down
//! the file — is noticed the same way: [`EditorPanelState::nav_tick`] samples
//! the caret each time the editor draws, and a caret that changed file, or
//! moved [`JUMP_LINES`] or more without the text changing under it, has jumped.
//! The place it left goes on the back stack. Nothing has to remember to report
//! a jump, so a new way of jumping cannot forget to.
//!
//! One history per tab, like a tab's strip of files: each tab is its own
//! editor group. A place in a file that has since been closed opens the file
//! again; one in an untitled buffer that is gone is skipped.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::Position;
use gpui_kit::{App, Context, Window};
use lyrel_foundation::core::machine::TabId;
use smallvec::{SmallVec, smallvec};

use super::outline::{self, Outline};
use super::{
    BufferId, CURSOR_SCROLL_ATTEMPTS, DocumentBufferGroup, EditorInput, EditorPanelState,
    place_cursor,
};
// test-only shell imports moved to the root anchor.
use lyrel_ui_base::host_ops::{HostId, SharedHost};
use lyrel_ui_base::host_registry::HostRegistry;

/// A text replacement's effect on the application's saved navigation lines.
#[derive(Clone, Copy, Debug)]
struct NavEdit {
    start_line: usize,
    end_line: usize,
    new_lines: usize,
    at_line_start: bool,
}

/// Compare borrowed chunks without decoding every scalar in unchanged text.
/// The iterators and the slice comparisons run in the same direction; chunk
/// boundaries may differ after an edit, so consume only the shorter remainder.
fn matching_chunk_bytes<'a>(
    mut left: impl Iterator<Item = &'a str>,
    mut right: impl Iterator<Item = &'a str>,
    limit: usize,
    reverse: bool,
) -> usize {
    let mut a: &[u8] = &[];
    let mut b: &[u8] = &[];
    let mut matched = 0;
    while matched < limit {
        while a.is_empty() {
            let Some(chunk) = left.next() else {
                return matched;
            };
            a = chunk.as_bytes();
        }
        while b.is_empty() {
            let Some(chunk) = right.next() else {
                return matched;
            };
            b = chunk.as_bytes();
        }
        let len = a.len().min(b.len()).min(limit - matched);
        let (a_part, b_part) = if reverse {
            (&a[a.len() - len..], &b[b.len() - len..])
        } else {
            (&a[..len], &b[..len])
        };
        if a_part != b_part {
            return matched
                + if reverse {
                    a_part
                        .iter()
                        .rev()
                        .zip(b_part.iter().rev())
                        .take_while(|(a, b)| a == b)
                        .count()
                } else {
                    a_part
                        .iter()
                        .zip(b_part.iter())
                        .take_while(|(a, b)| a == b)
                        .count()
                };
        }
        matched += len;
        if reverse {
            a = &a[..a.len() - len];
            b = &b[..b.len() - len];
        } else {
            a = &a[len..];
            b = &b[len..];
        }
    }
    matched
}

impl NavEdit {
    /// Edits use the old snapshot's coordinates, last first, so shifting a
    /// location through them never changes the coordinates of an earlier edit.
    fn between(
        old: &(impl Clone + Into<super::text::TextSnapshot>),
        new: &(impl Clone + Into<super::text::TextSnapshot>),
    ) -> SmallVec<[Self; 1]> {
        let old = old.clone().into();
        let new = new.clone().into();
        let shared = old.len().min(new.len());
        let start = old.floor_char_boundary(matching_chunk_bytes(
            old.chunks(),
            new.chunks(),
            shared,
            false,
        ));
        if start == old.len() && start == new.len() {
            return SmallVec::new();
        }
        let suffix = matching_chunk_bytes(
            old.reverse_chunks(),
            new.reverse_chunks(),
            shared - start,
            true,
        );
        // Byte matches may stop inside a shared UTF-8 encoding. Trim to scalar
        // boundaries before slicing; equal prefix/suffix bytes have the same
        // boundaries on both sides, even when their chunk layouts differ.
        let suffix = old.len() - old.ceil_char_boundary(old.len() - suffix);
        let at = old.offset_to_point(start);
        let edit = Self {
            start_line: at.row,
            end_line: old.offset_to_point(old.len() - suffix).row,
            new_lines: new
                .slice(start..new.len() - suffix)
                .chars()
                .filter(|&c| c == '\n')
                .count(),
            at_line_start: at.column == 0,
        };
        // Typing, a paste/deletion and a replacement confined to either side's
        // single line cannot contain an unchanged line between two edits.
        if edit.start_line == edit.end_line || edit.new_lines == 0 {
            return smallvec![edit];
        }

        // Only a two-sided multiline replacement needs line alignment. The
        // shared gutter diff sees the already-trimmed region, never the file.
        let old_region = old.slice(start..old.len() - suffix).to_string();
        let new_region = new.slice(start..new.len() - suffix).to_string();
        let offsets = |text: &str| {
            let mut at = 0;
            std::iter::once(0)
                .chain(text.split_inclusive('\n').map(|line| {
                    at += line.len();
                    at
                }))
                .collect::<Vec<_>>()
        };
        let old_offsets = offsets(&old_region);
        let new_offsets = offsets(&new_region);
        super::gutter::exact_diff_hunks(&old_region, &new_region)
            .into_iter()
            .rev()
            .map(|hunk| {
                let old_at = old_offsets[hunk.old.start];
                let old_text = &old_region[old_at..old_offsets[hunk.old.end]];
                let new_text = &new_region[new_offsets[hunk.new.start]..new_offsets[hunk.new.end]];
                // Line alignment can include an unchanged partial boundary
                // line. Trim it at Unicode scalar boundaries before shifting.
                let prefix = old_text
                    .chars()
                    .zip(new_text.chars())
                    .take_while(|(a, b)| a == b)
                    .map(|(ch, _)| ch.len_utf8())
                    .sum::<usize>();
                let suffix = old_text[prefix..]
                    .chars()
                    .rev()
                    .zip(new_text[prefix..].chars().rev())
                    .take_while(|(a, b)| a == b)
                    .map(|(ch, _)| ch.len_utf8())
                    .sum::<usize>();
                let at = old.offset_to_point(start + old_at + prefix);
                Self {
                    start_line: at.row,
                    end_line: old
                        .offset_to_point(start + old_at + old_text.len() - suffix)
                        .row,
                    new_lines: new_text[prefix..new_text.len() - suffix]
                        .bytes()
                        .filter(|&ch| ch == b'\n')
                        .count(),
                    at_line_start: at.column == 0,
                }
            })
            .collect()
    }

    fn shift(self, line: usize) -> usize {
        if line < self.start_line || (line == self.start_line && !self.at_line_start) {
            line
        } else if line >= self.end_line {
            line.saturating_sub(self.end_line - self.start_line)
                .saturating_add(self.new_lines)
        } else {
            self.start_line + (line - self.start_line).min(self.new_lines)
        }
    }
}

/// A caret that moves this many lines or more at once has jumped. Arrowing
/// and typing never do; a click, a search hit or Page Down do.
pub const JUMP_LINES: u32 = 10;

/// How many places the back stack keeps.
pub const MAX_HISTORY: usize = 50;

/// How long a Back or Forward waits for the file it asked for to open before
/// the caret is watched for jumps again.
const PENDING_TIMEOUT: Duration = Duration::from_secs(3);

/// How often an outline is rebuilt while the text keeps changing. Between
/// rebuilds the breadcrumbs show the last one, a keystroke or two stale.
const OUTLINE_THROTTLE: Duration = Duration::from_millis(250);

/// The key context the editor's chords are bound in: the text field's own.
///
/// Not a context of the editor panel's: gpui ranks a context-free binding as
/// deep as whatever has focus, so a panel-level binding would lose ⌘⇧O to the
/// workspace switcher. At the text field's depth, and listed after the
/// window's table, it wins. Only the editor panel handles these actions, so in
/// any other text field — or the terminal — the chord falls through to the
/// binding next in line.
pub const KEY_CONTEXT: &str = "Input";

/// One place the caret has been.
#[derive(Clone, Debug, PartialEq)]
pub struct NavLocation {
    pub host: HostId,
    /// Empty for an untitled buffer.
    pub path: PathBuf,
    /// Set only for an untitled buffer, which has no path to be found by and
    /// can be returned to only while it is still open.
    pub buffer: Option<BufferId>,
    pub pos: Position,
}

impl NavLocation {
    fn same_file(&self, other: &NavLocation) -> bool {
        self.host == other.host && self.path == other.path && self.buffer == other.buffer
    }

    /// In the same file and within a jump of each other: one place, as far
    /// as history is concerned.
    fn near(&self, other: &NavLocation) -> bool {
        self.same_file(other) && self.pos.line.abs_diff(other.pos.line) < JUMP_LINES
    }
}

/// Back and forward stacks, as a browser keeps them.
#[derive(Clone, Debug, Default)]
pub struct NavHistory {
    back: Vec<NavLocation>,
    forward: Vec<NavLocation>,
}

impl NavHistory {
    /// The caret jumped away from `from`. A new jump forgets the way forward,
    /// and a place near the last one recorded replaces it rather than
    /// stacking up beside it.
    pub fn push(&mut self, from: NavLocation) {
        self.forward.clear();
        match self.back.last_mut() {
            Some(last) if last.near(&from) => *last = from,
            _ => self.back.push(from),
        }
        if self.back.len() > MAX_HISTORY {
            self.back.remove(0);
        }
    }

    /// Where Back goes from `current`, which becomes the way forward.
    /// Places near `current` are passed over: going back to where you already
    /// are would look like the key did nothing.
    pub fn go_back(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let target = pop_past(&mut self.back, current.as_ref())?;
        if let Some(current) = current {
            self.forward.push(current);
        }
        Some(target)
    }

    /// Where Forward goes from `current`, which goes back on the back stack.
    pub fn go_forward(&mut self, current: Option<NavLocation>) -> Option<NavLocation> {
        let target = pop_past(&mut self.forward, current.as_ref())?;
        if let Some(current) = current {
            match self.back.last_mut() {
                Some(last) if last.near(&current) => *last = current,
                _ => self.back.push(current),
            }
        }
        Some(target)
    }

    /// Moves the places in one file along with edits made to it, so a place
    /// keeps pointing at the same code after lines above it come and go.
    fn shift(&mut self, file: &NavLocation, edits: &[NavEdit]) {
        for loc in self.back.iter_mut().chain(self.forward.iter_mut()) {
            if loc.same_file(file) {
                loc.pos.line = shift_line(loc.pos.line, edits);
            }
        }
    }

    /// Drops the places `keep` turns down, from both stacks.
    pub fn retain(&mut self, keep: impl Fn(&NavLocation) -> bool) {
        self.back.retain(&keep);
        self.forward.retain(&keep);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn lens(&self) -> (usize, usize) {
        (self.back.len(), self.forward.len())
    }
}

fn shift_line(line: u32, edits: &[NavEdit]) -> u32 {
    edits
        .iter()
        .fold(line as usize, |line, edit| edit.shift(line))
        .min(u32::MAX as usize) as u32
}

fn pop_past(stack: &mut Vec<NavLocation>, current: Option<&NavLocation>) -> Option<NavLocation> {
    loop {
        let top = stack.pop()?;
        if !current.is_some_and(|c| c.near(&top)) {
            return Some(top);
        }
    }
}

/// Where the caret is, and how long the text is — a text that changed length
/// since the last sample was being edited, and an edit is not a jump.
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub at: NavLocation,
    pub text_len: usize,
}

/// One tab's history, and the caret sample the next one is compared against.
#[derive(Default)]
pub struct TabNav {
    pub history: NavHistory,
    last: Option<Sample>,
    /// A Back or Forward on its way to a file that is still opening. Until it
    /// lands, the caret that has not got there yet is not a jump.
    pending: Option<(NavLocation, Instant)>,
}

impl TabNav {
    /// Compares a fresh sample against the last one and records a jump.
    /// `quiet` says the caret was moved by a key that pages or pastes, which
    /// can go a long way without anyone having jumped anywhere.
    pub fn observe(&mut self, now: Option<Sample>, at: Instant, quiet: bool) {
        if let Some((target, since)) = &self.pending {
            let arrived = now.as_ref().is_some_and(|s| s.at.same_file(target));
            if arrived || at.duration_since(*since) > PENDING_TIMEOUT {
                self.pending = None;
                if arrived {
                    self.last = now;
                    return;
                }
            } else {
                return;
            }
        }
        let Some(now) = now else {
            // No buffer in front: nothing to compare the next one against but
            // the last place the caret was, which is kept.
            return;
        };
        if let Some(last) = &self.last {
            let jumped = !last.at.same_file(&now.at)
                || (!quiet
                    && last.text_len == now.text_len
                    && last.at.pos.line.abs_diff(now.at.pos.line) >= JUMP_LINES);
            if jumped {
                self.history.push(last.at.clone());
            }
        }
        self.last = Some(now);
    }

    /// Moves the history, and the last sample, along with edits to a file.
    fn shift(&mut self, file: &NavLocation, edits: &[NavEdit]) {
        self.history.shift(file, edits);
        if let Some(last) = self.last.as_mut().filter(|l| l.at.same_file(file)) {
            last.at.pos.line = shift_line(last.at.pos.line, edits);
        }
    }

    fn expect(&mut self, target: NavLocation, at: Instant) {
        self.pending = Some((target, at));
    }
}

struct OutlineCache {
    language: gpui_kit::SharedString,
    parser: Option<outline::OutlineParser>,
    text: Option<super::text::TextSnapshot>,
    outline: Arc<Outline>,
    at: Instant,
    task: Option<gpui_kit::Task<()>>,
}

/// Go to Symbol's preview: where the caret was before the picker started
/// moving it, put back if the picker is dismissed.
struct SymbolPreview {
    buffer: BufferId,
    input: super::document_input::WeakEditorInput,
    origin: Position,
    scroll: gpui_kit::Point<gpui_kit::Pixels>,
}

/// The window's navigation state, held by `EditorPanelState`.
#[derive(Default)]
pub struct EditorNav {
    tabs: HashMap<TabId, TabNav>,
    outlines: HashMap<BufferId, OutlineCache>,
    /// Symbols handed in from elsewhere — a language server's
    /// `documentSymbol` — which win over the tree's.
    provided: HashMap<BufferId, Arc<Outline>>,
    preview: Option<SymbolPreview>,
    refresh_scheduled: bool,
    /// Persistent rope snapshots share unchanged text; no whole-buffer copy on typing.
    text_seen: HashMap<BufferId, super::text::TextSnapshot>,
    /// A key that pages or pastes was just pressed in the editor: the caret
    /// move it makes is not a jump.
    quiet_move: bool,
    _keystrokes: Option<gpui_kit::Subscription>,
}

/// Whether an action moves the caret a long way without jumping anywhere:
/// paging through the file, or pasting, undoing and redoing a large edit.
fn is_quiet_move(action: &dyn gpui_kit::Action) -> bool {
    use gpui_kit::component::input::{MovePageDown, MovePageUp, Paste, Redo, Undo};
    let any = action.as_any();
    any.is::<MovePageUp>()
        || any.is::<MovePageDown>()
        || any.is::<Paste>()
        || any.is::<Undo>()
        || any.is::<Redo>()
}

impl EditorNav {
    pub fn new(cx: &mut Context<EditorPanelState>) -> Self {
        let keystrokes = cx.observe_keystrokes(|this, event, window, cx| {
            if event.action.as_deref().is_some_and(is_quiet_move)
                && this.panel_has_focus(window, cx)
            {
                this.nav.quiet_move = true;
            }
        });
        Self {
            _keystrokes: Some(keystrokes),
            ..Self::default()
        }
    }

    pub(super) fn invalidate_outline(&mut self, id: BufferId) {
        self.outlines.remove(&id);
    }

    pub fn track_buffer(&mut self, id: BufferId, text: super::text::TextSnapshot) {
        self.text_seen.insert(id, text);
    }

    pub fn forget_tab(&mut self, tab: TabId) {
        self.tabs.remove(&tab);
    }

    pub fn forget_buffer(&mut self, id: BufferId) {
        self.outlines.remove(&id);
        self.text_seen.remove(&id);
        self.provided.remove(&id);
        for nav in self.tabs.values_mut() {
            nav.history.retain(|l| l.buffer != Some(id));
        }
    }

    /// 测试断言"看一眼不算跳转":`tab` 没有记录任何后退位置。
    #[cfg(any(test, feature = "test-support"))]
    pub fn tab_back_is_empty(&self, tab: TabId) -> bool {
        self.tabs
            .get(&tab)
            .is_none_or(|nav| nav.history.lens().0 == 0)
    }
}

/// Where a Back or Forward wants the shell to go: an open buffer to show,
/// or a path to open again on its host. The entity has already recorded the
/// pending jump; the shell performs the open the value describes.
pub enum NavOpen {
    /// Show this buffer in its tab, with the caret at `pos`.
    Show { id: BufferId, pos: Position },
    /// Open this path on `host`, with the caret at `pos`.
    Open {
        host: SharedHost,
        path: PathBuf,
        pos: Position,
    },
}

/// What the breadcrumb row needs to know about the file it names. Raw facts
/// only: spelling the path against the project root is the shell's job.
pub struct BreadcrumbFacts {
    pub label: gpui_kit::SharedString,
    pub path: PathBuf,
    pub untitled: bool,
    pub language: gpui_kit::SharedString,
    pub host: HostId,
    pub separator: char,
    /// The caret in the text presentation the symbols chain from; `None`
    /// for a picture, which has no breadcrumb row at all.
    pub caret: Option<Position>,
}

impl EditorPanelState {
    /// Whether anything in the editor panel — the text of any open buffer,
    /// the header strip's keyboard, the empty panel's focus, or a prompt —
    /// holds the focus. The shell's wider `editor_panel_has_focus` also
    /// counts a Markdown find box; a quiet move typed there never moves the
    /// caret, so not marking it is safe.
    pub fn panel_has_focus(&self, window: &Window, cx: &App) -> bool {
        if self.strip_keyboard.is_focused(window)
            || self.empty_focus.is_focused(window)
            || self.bar_has_focus(window, cx)
        {
            return true;
        }
        self.buffers.iter().any(|file| {
            file.input
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        })
    }

    /// Where the caret is in the buffer in front, if there is one.
    /// A picture shows nothing the caret could be at: it does not enter
    /// navigation history as a fake line 1.
    fn nav_here(&self, tab: TabId, code: &DocumentBufferGroup, cx: &App) -> Option<Sample> {
        let f = self.active_file(code)?;
        let input = self.active_editor_input(tab, code)?;
        let text = input.text()?;
        let state = text.read(cx);
        Some(Sample {
            at: NavLocation {
                host: f.host.id(),
                path: f.path.clone(),
                buffer: f.untitled.map(|_| f.id()),
                pos: state.cursor_position(),
            },
            text_len: state.text().len(),
        })
    }

    /// Samples the caret for jumps. Called whenever the editor draws, which
    /// every caret move and every edit makes it do. `tab`/`code` are the
    /// shell's active-tab answer, passed as values.
    pub fn nav_tick(
        &mut self,
        tab: Option<TabId>,
        code: Option<&DocumentBufferGroup>,
        cx: &mut Context<Self>,
    ) {
        // The picker moving the caret around is looking, not jumping; the
        // jump it ends in is seen on the first draw after it closes.
        if self.nav.preview.is_some() {
            return;
        }
        let Some(tab) = tab else { return };
        let now = code.and_then(|code| self.nav_here(tab, code, cx));
        let quiet = std::mem::take(&mut self.nav.quiet_move);
        self.nav
            .tabs
            .entry(tab)
            .or_default()
            .observe(now, Instant::now(), quiet);
    }

    /// A buffer changed: move saved locations by the actual text replacement,
    /// including undo, reload and LSP edits rather than depending on a widget log.
    pub fn nav_note_edit(&mut self, id: BufferId, cx: &mut Context<Self>) {
        let Some(f) = self.buffers.get(id) else {
            return;
        };
        let file = NavLocation {
            host: f.host.id(),
            path: f.path.clone(),
            buffer: f.untitled.map(|_| id),
            pos: Position::default(),
        };
        let Some(current) = f.input.text().map(|text| text.read(cx).text().clone()) else {
            // No text changed: a reload of a picture is not a text edit.
            return;
        };
        let Some(previous) = self.nav.text_seen.insert(id, current.clone()) else {
            return;
        };
        let referenced = self.nav.tabs.values().any(|nav| {
            nav.history
                .back
                .iter()
                .chain(nav.history.forward.iter())
                .any(|at| at.same_file(&file))
                || nav
                    .last
                    .as_ref()
                    .is_some_and(|sample| sample.at.same_file(&file))
        });
        if !referenced {
            return;
        }
        let edits = NavEdit::between(&previous, &current);
        for nav in self.nav.tabs.values_mut() {
            nav.shift(&file, &edits);
        }
    }

    /// Back (or, with `forward`, Forward) through `tab`'s history. Settles
    /// the caret's latest move first, then walks the stack past targets that
    /// are gone for good; the shell performs the open the return describes.
    pub fn navigate(
        &mut self,
        tab: TabId,
        code: Option<&DocumentBufferGroup>,
        forward: bool,
        cx: &mut Context<Self>,
    ) -> Option<NavOpen> {
        // Settle the caret's latest move first, or a jump made since the
        // last draw would be lost.
        self.nav_tick(Some(tab), code, cx);
        loop {
            let current = code
                .and_then(|code| self.nav_here(tab, code, cx))
                .map(|s| s.at);
            let nav = self.nav.tabs.entry(tab).or_default();
            let target = match forward {
                true => nav.history.go_forward(current),
                false => nav.history.go_back(current),
            };
            let target = target?;
            if let Some(open) = self.nav_consider(tab, target, cx) {
                return Some(open);
            }
        }
    }

    /// Records the expectation of reaching `target` and describes the open
    /// the shell should perform. `None` when the target is gone for good —
    /// an untitled buffer that was closed, a machine no longer connected.
    fn nav_consider(&mut self, tab: TabId, target: NavLocation, cx: &App) -> Option<NavOpen> {
        let at = Instant::now();
        if let Some(id) = target.buffer {
            self.buffers.get(id)?;
            self.nav
                .tabs
                .entry(tab)
                .or_default()
                .expect(target.clone(), at);
            return Some(NavOpen::Show {
                id,
                pos: target.pos,
            });
        }
        let host = HostRegistry::lookup(cx, target.host)?;
        self.nav
            .tabs
            .entry(tab)
            .or_default()
            .expect(target.clone(), at);
        Some(NavOpen::Open {
            host,
            path: target.path.clone(),
            pos: target.pos,
        })
    }

    // ---- Outline ----

    /// Replaces the tree's symbols for `buffer` with ones found elsewhere — a
    /// language server's `textDocument/documentSymbol`, flattened with
    /// [`Outline::from_nodes`]. `None` goes back to the tree's. The caller
    /// keeps them current: they are shown as given until replaced.
    pub fn set_document_symbols(
        &mut self,
        buffer: BufferId,
        symbols: Option<Outline>,
        cx: &mut Context<Self>,
    ) {
        match symbols {
            Some(outline) => self.nav.provided.insert(buffer, Arc::new(outline)),
            None => self.nav.provided.remove(&buffer),
        };
        cx.notify();
    }

    /// Breadcrumbs retain the last outline while native Markdown is parsed off
    /// the UI thread. Explicit symbol navigation still requests current text.
    pub fn outline(
        &mut self,
        id: BufferId,
        fresh: bool,
        cx: &mut Context<Self>,
    ) -> Option<Arc<Outline>> {
        if let Some(provided) = self.nav.provided.get(&id) {
            return Some(provided.clone());
        }
        let f = self.buffers.get(id)?;
        let language: gpui_kit::SharedString = f.language().to_owned().into();
        // Symbols are facts about text: a document without text has no outline.
        let text = f.input.text()?.read(cx).text().clone();
        let native_markdown = f.input.markdown().is_some();
        if !outline::supports(&language) {
            return None;
        }
        if let Some(cache) = self.nav.outlines.get(&id) {
            let current =
                cache.language == language && cache.text.as_ref().is_some_and(|old| old == &text);
            if current {
                return Some(cache.outline.clone());
            }
            if cache.language == language
                && !fresh
                && (cache.task.is_some() || cache.at.elapsed() < OUTLINE_THROTTLE)
            {
                let stale = cache.outline.clone();
                if cache.task.is_none() {
                    self.schedule_nav_refresh(cx);
                }
                return Some(stale);
            }
        }
        let mut previous = self
            .nav
            .outlines
            .remove(&id)
            .filter(|cache| cache.language == language);
        let mut parser = previous
            .as_mut()
            .and_then(|cache| cache.parser.take())
            .or_else(|| outline::OutlineParser::new(&language))?;
        if native_markdown && !fresh {
            let (completed, stale) = previous
                .map(|cache| (cache.text, cache.outline))
                .unwrap_or_default();
            let background = cx.background_executor().spawn(async move {
                let outline = Arc::new(parser.parse(&text));
                (parser, text, outline)
            });
            let task_language = language.clone();
            let task = cx.spawn(async move |editor, cx| {
                let (parser, text, outline) = background.await;
                let _ = editor.update(cx, |editor, cx| {
                    let current = editor.buffers.get(id).is_some_and(|file| {
                        file.language() == task_language.as_ref()
                            && file
                                .input
                                .text()
                                .is_some_and(|now| now.read(cx).text() == text)
                    });
                    let Some(cache) = editor
                        .nav
                        .outlines
                        .get_mut(&id)
                        .filter(|cache| cache.language == task_language)
                    else {
                        return;
                    };
                    cache.parser = Some(parser);
                    cache.task = None;
                    if current {
                        cache.text = Some(text);
                        cache.outline = outline;
                    }
                    cx.notify();
                });
            });
            self.nav.outlines.insert(
                id,
                OutlineCache {
                    language,
                    parser: None,
                    text: completed,
                    outline: stale.clone(),
                    at: Instant::now(),
                    task: Some(task),
                },
            );
            return Some(stale);
        }
        // A fresh request cancels the pending breadcrumb owner before replacing it.
        drop(previous);
        let outline = Arc::new(parser.parse(&text));
        self.nav.outlines.insert(
            id,
            OutlineCache {
                language,
                parser: Some(parser),
                text: Some(text),
                outline: outline.clone(),
                at: Instant::now(),
                task: None,
            },
        );
        Some(outline)
    }

    fn schedule_nav_refresh(&mut self, cx: &mut Context<Self>) {
        if self.nav.refresh_scheduled {
            return;
        }
        self.nav.refresh_scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(OUTLINE_THROTTLE).await;
            let _ = this.update(cx, |this, cx| {
                this.nav.refresh_scheduled = false;
                cx.notify();
            });
        })
        .detach();
    }

    // ---- Symbol preview ----

    /// Shows a symbol the picker is on, leaving the keyboard in the picker.
    pub fn symbol_preview(&mut self, line: u32, column: u32, cx: &mut Context<Self>) {
        let Some(input) = self
            .nav
            .preview
            .as_ref()
            .and_then(|preview| preview.input.upgrade())
        else {
            return;
        };
        let Some(text) = input.text() else {
            return;
        };
        let offset = text
            .read(cx)
            .text()
            .position_to_offset(&Position::new(line, column));
        text.set_selected_range(offset..offset, cx);
    }

    /// Begins a preview in the file in front for a picker someone else
    /// filled — Find References (`ui::lsp`) — so arrowing through it moves
    /// the caret and closing it puts the caret back, as Go to Symbol does.
    pub fn begin_preview(&mut self, tab: TabId, code: &DocumentBufferGroup, cx: &App) {
        let Some(f) = self.active_file(code) else {
            return;
        };
        let id = f.id();
        let Some(input) = self.active_editor_input(tab, code) else {
            return;
        };
        // A text-only request: pictures have no caret to restore.
        let Some(text) = input.text() else {
            return;
        };
        let (origin, scroll) = (
            text.read(cx).cursor_position(),
            input.read(cx).scroll_offset(),
        );
        self.nav_start_preview(id, input.downgrade(), origin, scroll);
    }

    /// Remembers where the caret was before a picker started moving it, so
    /// dismissing the picker puts it back. Go to Symbol fills the picker
    /// itself; the shell asks for this once the picker is open.
    pub fn nav_start_preview(
        &mut self,
        buffer: BufferId,
        input: super::document_input::WeakEditorInput,
        origin: Position,
        scroll: gpui_kit::Point<gpui_kit::Pixels>,
    ) {
        self.nav.preview = Some(SymbolPreview {
            buffer,
            input,
            origin,
            scroll,
        });
    }

    /// The buffer a preview is running in, if one is.
    pub fn preview_buffer(&self) -> Option<BufferId> {
        self.nav.preview.as_ref().map(|p| p.buffer)
    }

    /// The picker's choice is final: the caret stays where it took it.
    pub fn preview_commit(&mut self) {
        self.nav.preview = None;
    }

    /// The picker went away without a choice: the caret and the scroll go
    /// back to where they were, and so does the keyboard.
    pub fn preview_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preview) = self.nav.preview.take() else {
            return;
        };
        let Some(input) = preview.input.upgrade() else {
            return;
        };
        let Some(text) = input.text() else {
            return;
        };
        text.set_cursor_position(preview.origin, window, cx);
        input.set_scroll_offset(preview.scroll, cx);
    }

    /// Puts the caret on a 0-based position in the buffer in front.
    pub fn go_to_position(
        &mut self,
        tab: TabId,
        code: Option<&DocumentBufferGroup>,
        line: u32,
        column: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.nav.preview = None;
        let Some(code) = code else {
            return;
        };
        let Some(input) = self.active_editor_input(tab, code) else {
            return;
        };
        place_cursor(
            input,
            Position::new(line, column),
            CURSOR_SCROLL_ATTEMPTS,
            window,
            cx,
        );
    }

    // ---- Breadcrumbs ----

    /// The input the breadcrumb row chains symbols from: the tab/group's
    /// text presentation when one exists, the shared input otherwise.
    fn breadcrumb_input(
        &self,
        id: BufferId,
        tab: TabId,
        group: super::split::GroupId,
    ) -> Option<EditorInput> {
        let f = self.buffers.get(id)?;
        Some(
            f.presentations
                .markdown_existing(tab, group)
                .map(EditorInput::Markdown)
                .or_else(|| {
                    f.presentations
                        .svg_existing(tab, group)
                        .map(EditorInput::Svg)
                })
                .or_else(|| {
                    f.presentations
                        .json_existing(tab, group)
                        .map(EditorInput::Json)
                })
                .or_else(|| {
                    f.presentations
                        .yaml_existing(tab, group)
                        .map(EditorInput::Yaml)
                })
                .or_else(|| {
                    f.presentations
                        .toml_existing(tab, group)
                        .map(EditorInput::Toml)
                })
                .or_else(|| {
                    f.presentations
                        .csv_existing(tab, group)
                        .map(EditorInput::Csv)
                })
                .or_else(|| {
                    f.presentations
                        .xml_existing(tab, group)
                        .map(EditorInput::Xml)
                })
                .or_else(|| {
                    f.presentations
                        .drawio_existing(tab, group)
                        .map(EditorInput::Drawio)
                })
                .unwrap_or_else(|| f.input.clone()),
        )
    }

    /// The facts about `id` the shell's breadcrumb row renders: its name,
    /// where it lives, whether it has an outline, and the caret the symbols
    /// chain from — `None` for a picture, which gets no row.
    pub fn breadcrumb_facts(
        &self,
        id: BufferId,
        tab: TabId,
        group: super::split::GroupId,
        cx: &App,
    ) -> Option<BreadcrumbFacts> {
        let f = self.buffers.get(id)?;
        let caret = self
            .breadcrumb_input(id, tab, group)
            .and_then(|input| Some(input.text()?.read(cx).cursor_position()));
        Some(BreadcrumbFacts {
            label: f.label(),
            path: f.path.clone(),
            untitled: f.untitled.is_some(),
            language: f.language().to_owned().into(),
            host: f.host.id(),
            separator: f.host.separator(),
            caret,
        })
    }
}

/// A path as the breadcrumbs spell it: from inside the project root it is in,
/// with the root's own name first, or whole when it is in none.
pub fn path_segments(path: &Path, roots: &[PathBuf]) -> Vec<String> {
    let sep = lyrel_host::path::detect_separator(&path.to_string_lossy());
    path_segments_for_sep(path, roots, sep)
}

/// [`path_segments`] using the owning host's path separator so cross-OS remote
/// paths (e.g. `C:\work\proj\src\lib.rs` on a macOS desktop) split cleanly.
pub fn path_segments_for_sep(path: &Path, roots: &[PathBuf], sep: char) -> Vec<String> {
    if let Some((root, rel)) = roots
        .iter()
        .find_map(|r| lyrel_host::path::strip_prefix_slash(path, r, sep).map(|rel| (r, rel)))
    {
        let mut out = Vec::new();
        if let Some(name) = lyrel_host::path::file_name(root, sep) {
            out.push(name);
        }
        out.extend(
            rel.split('/')
                .filter(|s| !s.is_empty() && *s != ".")
                .map(str::to_string),
        );
        return out;
    }
    lyrel_host::path::segments(path, sep)
}

#[cfg(test)]
mod tests {
    use super::super::text::TextSnapshot;
    use super::*;

    fn at(path: &str, line: u32) -> NavLocation {
        NavLocation {
            host: HostId::LOCAL,
            path: PathBuf::from(path),
            buffer: None,
            pos: Position::new(line, 0),
        }
    }

    fn sample(path: &str, line: u32, len: usize) -> Option<Sample> {
        Some(Sample {
            at: at(path, line),
            text_len: len,
        })
    }

    #[test]
    fn back_and_forward_walk_the_places_jumped_from() {
        let mut h = NavHistory::default();
        h.push(at("a.rs", 10));
        h.push(at("b.rs", 40));
        // Now at c.rs:5.
        assert_eq!(h.go_back(Some(at("c.rs", 5))), Some(at("b.rs", 40)));
        assert_eq!(h.go_back(Some(at("b.rs", 40))), Some(at("a.rs", 10)));
        assert_eq!(h.go_back(Some(at("a.rs", 10))), None);
        assert_eq!(h.go_forward(Some(at("a.rs", 10))), Some(at("b.rs", 40)));
        assert_eq!(h.go_forward(Some(at("b.rs", 40))), Some(at("c.rs", 5)));
        assert_eq!(h.go_forward(Some(at("c.rs", 5))), None);
    }

    #[test]
    fn a_new_jump_forgets_the_way_forward() {
        let mut h = NavHistory::default();
        h.push(at("a.rs", 10));
        h.push(at("b.rs", 40));
        h.go_back(Some(at("c.rs", 5)));
        assert_eq!(h.lens(), (1, 1));
        h.push(at("b.rs", 40));
        assert_eq!(h.lens(), (2, 0));
        assert_eq!(h.go_forward(Some(at("d.rs", 0))), None);
    }

    #[test]
    fn places_near_each_other_are_one_entry() {
        let mut h = NavHistory::default();
        h.push(at("a.rs", 10));
        h.push(at("a.rs", 14));
        assert_eq!(h.lens(), (1, 0));
        h.push(at("a.rs", 30));
        h.push(at("b.rs", 14));
        assert_eq!(h.lens(), (3, 0));
        // Back from right beside the last entry passes over it.
        assert_eq!(h.go_back(Some(at("b.rs", 16))), Some(at("a.rs", 30)));
    }

    #[test]
    fn the_back_stack_is_capped() {
        let mut h = NavHistory::default();
        for i in 0..(MAX_HISTORY as u32 + 5) {
            h.push(at("a.rs", i * JUMP_LINES));
        }
        assert_eq!(h.lens().0, MAX_HISTORY);
        let mut oldest = None;
        let mut cur = at("z.rs", 0);
        while let Some(l) = h.go_back(Some(cur.clone())) {
            cur = l.clone();
            oldest = Some(l);
        }
        assert_eq!(oldest, Some(at("a.rs", 5 * JUMP_LINES)));
    }

    #[test]
    fn closed_untitled_buffers_can_be_dropped() {
        let mut h = NavHistory::default();
        let mut untitled = at("", 3);
        untitled.buffer = Some(BufferId::new());
        h.push(untitled);
        h.push(at("a.rs", 0));
        h.retain(|l| l.buffer.is_none());
        assert_eq!(h.lens(), (1, 0));
    }

    #[test]
    fn the_tracker_records_jumps_but_not_walks_or_edits() {
        let t0 = Instant::now();
        let mut nav = TabNav::default();
        nav.observe(sample("a.rs", 0, 100), t0, false);
        // Arrowing down a line at a time is not a jump.
        for line in 1..=30 {
            nav.observe(sample("a.rs", line, 100), t0, false);
        }
        assert_eq!(nav.history.lens(), (0, 0));
        // Pasting forty lines moves the caret forty lines, and is an edit.
        nav.observe(sample("a.rs", 70, 900), t0, false);
        assert_eq!(nav.history.lens(), (0, 0));
        // A click far away is.
        nav.observe(sample("a.rs", 300, 900), t0, false);
        assert_eq!(nav.history.back, [at("a.rs", 70)]);
        // So is another file coming forward.
        nav.observe(sample("b.rs", 0, 10), t0, false);
        assert_eq!(nav.history.back, [at("a.rs", 70), at("a.rs", 300)]);
        // No buffer in front keeps the last place for the next one.
        nav.observe(None, t0, false);
        nav.observe(sample("c.rs", 0, 10), t0, false);
        assert_eq!(nav.history.back.last(), Some(&at("b.rs", 0)));
    }

    #[test]
    fn a_pending_back_is_not_mistaken_for_a_jump() {
        let t0 = Instant::now();
        let mut nav = TabNav::default();
        nav.observe(sample("a.rs", 0, 10), t0, false);
        nav.observe(sample("b.rs", 50, 10), t0, false);
        let target = nav.history.go_back(Some(at("b.rs", 50))).unwrap();
        nav.expect(target, t0);
        // The file is still opening: b.rs is on screen, and that is fine.
        nav.observe(sample("b.rs", 50, 10), t0, false);
        nav.observe(sample("a.rs", 0, 10), t0, false);
        assert_eq!(nav.history.lens(), (0, 1));
        // A target that never arrives stops being waited on.
        nav.expect(at("gone.rs", 0), t0);
        nav.observe(
            sample("a.rs", 0, 10),
            t0 + PENDING_TIMEOUT + Duration::from_secs(1),
            false,
        );
        nav.observe(
            sample("b.rs", 0, 10),
            t0 + PENDING_TIMEOUT + Duration::from_secs(1),
            false,
        );
        assert_eq!(nav.history.back, [at("a.rs", 0)]);
    }

    #[test]
    fn paging_pasting_and_undoing_are_the_quiet_moves() {
        use gpui_kit::component::input::{MoveDown, MovePageDown, MovePageUp, Paste, Redo, Undo};
        assert!(is_quiet_move(&MovePageDown));
        assert!(is_quiet_move(&MovePageUp));
        assert!(is_quiet_move(&Paste));
        assert!(is_quiet_move(&Undo));
        assert!(is_quiet_move(&Redo));
        assert!(!is_quiet_move(&MoveDown));
    }

    #[test]
    fn a_page_down_or_a_paste_is_not_a_jump() {
        let t0 = Instant::now();
        let mut nav = TabNav::default();
        nav.observe(sample("a.rs", 0, 100), t0, false);
        nav.observe(sample("a.rs", 60, 100), t0, true);
        nav.observe(sample("a.rs", 120, 100), t0, true);
        assert_eq!(nav.history.lens(), (0, 0));
        // Only the move the key made: the next one is judged on its own.
        nav.observe(sample("a.rs", 400, 100), t0, false);
        assert_eq!(nav.history.back, [at("a.rs", 120)]);
    }

    #[test]
    fn saved_locations_follow_unicode_replacements_at_line_boundaries() {
        for (old, new, line, expected) in [
            ("α\nβ\nγ\n", "注\n释\nα\nβ\nγ\n", 0, 2),
            ("α\nβ\nγ\nδ\n", "α\nδ\n", 2, 1),
            ("α\nβ\nγ\nδ\n", "α\nδ\n", 3, 1),
            ("αβ\nγ\n", "α🙂β\nγ\n", 1, 1),
            ("α\nβ\nγ\nδ\nε\n", "β\nγ\nε\n", 2, 1),
            ("α\nβ\nγ\nδ\n", "注\nα\nβ\n🙂\nγ\nδ\n", 1, 2),
            ("α\nβ\nγ\n", "α改\nβ\nγ改\n", 1, 1),
            // Equal leading/trailing UTF-8 bytes are not equal scalar values.
            ("Ā\ntarget\n", "Ă\ninserted\ntarget\n", 1, 2),
            ("X\n\u{80}\ntarget\n", "X\nnew\nÀ\ntarget\n", 2, 3),
        ] {
            let edits = NavEdit::between(
                &TextSnapshot::Shared(Arc::new(old.into())),
                &TextSnapshot::Shared(Arc::new(new.into())),
            );
            let mut history = NavHistory::default();
            history.push(at("a.rs", line));
            history.shift(&at("a.rs", 0), &edits);
            let target = history.go_back(Some(at("other.rs", 0))).unwrap();
            assert_eq!(target.pos.line, expected, "{old:?} -> {new:?}");
        }
    }

    #[test]
    fn saved_places_survive_unicode_edits_across_different_rope_chunks() {
        // Distinct lines make the saved place's identity unambiguous even when
        // the exact multiline diff has to align edits at both ends of the file.
        let source = (0..1500)
            .map(|line| format!("{line}: 一α😀\n"))
            .collect::<String>();
        let before = gpui_kit::component::input::Rope::from(source.as_str());
        let mut after = before.clone();
        after.insert(0, "prefix\n");
        let prefix_only = TextSnapshot::Code(after.clone());
        after.insert(after.len(), "tail\n");
        let mut tail_only = before.clone();
        tail_only.insert(tail_only.len(), "tail\n");
        let (before, after, tail_only) = (
            TextSnapshot::Code(before),
            TextSnapshot::Code(after),
            TextSnapshot::Code(tail_only),
        );
        for (old, new, from, expected) in [
            (&before, &prefix_only, 700, 701),
            (&prefix_only, &before, 701, 700),
            (&before, &tail_only, 700, 700),
            (&tail_only, &before, 700, 700),
            (&before, &after, 700, 701),
            (&before, &after, 1499, 1500),
            (&after, &before, 701, 700),
            (&after, &before, 1500, 1499),
        ] {
            let mut history = NavHistory::default();
            history.push(at("unicode.txt", from));
            history.shift(&at("unicode.txt", 0), &NavEdit::between(old, new));
            assert_eq!(
                history.go_back(None),
                Some(at("unicode.txt", expected)),
                "saved line {from} should follow its unchanged numbered content to {expected}; old/new bytes: {}/{}",
                old.len(),
                new.len(),
            );
        }
    }

    #[test]
    fn unchanged_places_between_edits_follow_back_forward_and_inverse_edits() {
        let before = (0..120)
            .map(|line| format!("// 第{line}行🙂\n"))
            .collect::<String>();
        let after = format!(
            "use std::fmt;\n{}",
            before.replace("// 第100行🙂", "// 第100行🙂\n// 补全")
        );
        let before = TextSnapshot::Shared(Arc::new(before));
        let after = TextSnapshot::Shared(Arc::new(after));
        let mut history = NavHistory::default();
        history.push(at("a.rs", 50));
        history.push(at("other.rs", 0));
        assert_eq!(
            history.go_back(Some(at("a.rs", 110))),
            Some(at("other.rs", 0))
        );

        for (old, new, middle, bottom) in [
            (&before, &after, 51, 112),
            (&after, &before, 50, 110),
            (&before, &after, 51, 112),
        ] {
            history.shift(&at("a.rs", 0), &NavEdit::between(old, new));
            assert_eq!(
                history.go_back(Some(at("other.rs", 0))),
                Some(at("a.rs", middle))
            );
            assert_eq!(
                history.go_forward(Some(at("a.rs", middle))),
                Some(at("other.rs", 0))
            );
            assert_eq!(
                history.go_forward(Some(at("other.rs", 0))),
                Some(at("a.rs", bottom))
            );
            assert_eq!(
                history.go_back(Some(at("a.rs", bottom))),
                Some(at("other.rs", 0))
            );
        }
    }

    #[test]
    fn large_multiline_edits_do_not_approximate_unchanged_history_targets() {
        let before = (0..1600)
            .map(|line| format!("line {line}\n"))
            .collect::<String>();
        let after = "import\n".to_string()
            + &(0..1600)
                .map(|line| {
                    if (600..1000).contains(&line) {
                        format!("line {line}\n")
                    } else {
                        format!("changed {line}\n")
                    }
                })
                .collect::<String>();
        let before = TextSnapshot::Shared(Arc::new(before));
        let after = TextSnapshot::Shared(Arc::new(after));
        let mut history = NavHistory::default();
        history.push(at("a.rs", 800));
        history.shift(&at("a.rs", 0), &NavEdit::between(&before, &after));
        assert_eq!(history.go_back(None), Some(at("a.rs", 801)));
        history.push(at("a.rs", 801));
        history.shift(&at("a.rs", 0), &NavEdit::between(&after, &before));
        assert_eq!(history.go_back(None), Some(at("a.rs", 800)));
    }

    #[test]
    fn places_move_with_lines_inserted_or_deleted_above_them() {
        let mut nav = TabNav::default();
        let t0 = Instant::now();
        nav.observe(sample("a.rs", 40, 10), t0, false);
        nav.observe(sample("b.rs", 0, 10), t0, false);
        nav.history.push(at("a.rs", 90));
        // Three lines pasted at line 10 of a.rs, then lines 20..=29 deleted.
        let edits = [
            NavEdit {
                start_line: 10,
                end_line: 10,
                new_lines: 3,
                at_line_start: false,
            },
            NavEdit {
                start_line: 20,
                end_line: 30,
                new_lines: 0,
                at_line_start: false,
            },
        ];
        nav.shift(&at("a.rs", 0), &edits);
        // b.rs is untouched; 40 → 43 → 33, 90 → 93 → 83.
        assert_eq!(nav.history.back, [at("a.rs", 33), at("a.rs", 83)]);
        nav.shift(&at("b.rs", 0), &edits[..1]);
        assert_eq!(nav.last.as_ref().unwrap().at, at("b.rs", 0));
    }

    #[test]
    fn breadcrumb_paths_start_at_their_project() {
        let roots = [PathBuf::from("/work/lyrel")];
        assert_eq!(
            path_segments(Path::new("/work/lyrel/src/ui/code_editor.rs"), &roots),
            ["lyrel", "src", "ui", "code_editor.rs"]
        );
        assert_eq!(
            path_segments(Path::new("/etc/hosts"), &roots),
            ["etc", "hosts"]
        );

        let win_roots = [PathBuf::from(r"C:\work\proj")];
        assert_eq!(
            path_segments_for_sep(Path::new(r"C:\work\proj\src\lib.rs"), &win_roots, '\\'),
            ["proj", "src", "lib.rs"]
        );
        assert_eq!(
            path_segments_for_sep(Path::new(r"D:\other\file.rs"), &win_roots, '\\'),
            ["other", "file.rs"]
        );
    }
}
