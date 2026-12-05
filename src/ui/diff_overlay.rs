use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _, h_flex,
    v_flex,
};
use gpui_kit::{
    AnyElement, Background, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, SharedString, Window, div, prelude::*, px, rems,
};

use crate::core::git::status::DecoStatus;
use crate::ui::scm::diff::{
    self as git_diff, CommitLabel, DiffSnapshot, DiffSource, DiffStats, FileDiff, FileStatus,
    LineKind, MAX_RENDERED_FILES, Truncation,
};
use lyrel_content_diff::ChangeMagnitude;
use lyrel_content_diff::svg::SvgVisualFailure;
use lyrel_core::core::config::{DiffContentPreset, DiffViewMode};
use lyrel_ui_base::config::Config;

/// How much of an untracked file the preview will read. Past this the card
/// says the read failed rather than showing a silently cut-off file — and the
/// line budget below cuts rendering long before this does anyway.
const MAX_PREVIEW_BYTES: u64 = 4 * 1024 * 1024;
use crate::ui::app::LyrelApp;
#[cfg(test)]
use crate::ui::content_diff::ContentFile;
use crate::ui::content_diff::{
    ContentCompletion, ContentFailure, ContentFetchKey, ContentRequest, ContentResult,
    ContentState, fetch_content, non_text_hint, plan_for,
};
use crate::ui::diff_code::{CodeDiff, PaintRole, code_mode, is_code_row};
use crate::ui::diff_list::{ContentViews, DiffRow, FileHead, RowAt};
use crate::ui::diff_probe::{DiffProbeKey, ProbeCompletion, ProbeRequest};
use crate::ui::diff_rows::{DiffSelection, Side, SplitCell, SplitRow, UnifiedRow, expand_tabs};
use crate::ui::document_column::{
    DocumentChrome, glyph_content, glyph_split, glyph_unified, switch_cell_sliding, switch_ink,
    switch_track, switch_track_sliding,
};
use crate::ui::right_panel::{HEADING, META, META_MONO, TEXT, TEXT_MONO, git_badge, info_chip};
use crate::ui::scm::path::relative_time;
use crate::ui::scm::status::{status_color, status_glyph};
use crate::ui::window_chrome::TitleStripRow as _;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt, t_plural};
use lyrel_ui_base::rounding;

mod code_review;
use code_review::{CodeAnchor, CodeReview};

pub(crate) enum DiffLoad {
    Loading,
    Ready(Arc<DiffSnapshot>),
    NotARepo,
}

pub(crate) struct DiffOverlayState {
    pub(crate) block: Option<lyrel_core::core::machine::workbench::BlockId>,
    pub(crate) host_id: lyrel_ui_base::host_ops::HostId,
    pub(crate) cwd: PathBuf,
    /// Which patch this overlay is showing. Part of its identity, not a
    /// setting: two sources over one directory are two different overlays.
    pub(crate) source: DiffSource,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) load: DiffLoad,
    pub(crate) loading: bool,
    pub(crate) expanded: HashMap<String, bool>,
    pub(crate) focus: Option<String>,
    /// A synthesized all-added card for a focused *untracked* file, keyed by
    /// path; `None` in the value means the read failed. git has no patch for
    /// an untracked file, so focusing one reads its bytes instead — lazily,
    /// only for the file on screen, never for the whole list. Cleared when a
    /// fresh snapshot lands, so an edit to the file shows up on the same
    /// cadence a tracked file's does.
    pub(crate) preview: Option<(String, Option<Arc<FileDiff>>)>,
    pub(crate) preview_loading: Option<String>,
    /// The rows the pointer has dragged over, and whether it is still down.
    ///
    /// A diff is read in order to be copied out of, and until this existed the
    /// text on screen was unreachable — no selection, no clipboard, nothing
    /// but retyping it (#721). Line-granular on purpose: the rows are a grid
    /// of independent elements, not one text run, so a range of them is the
    /// selection this layout can honestly offer.
    pub(crate) selection: Option<DiffSelection>,
    pub(crate) selecting: bool,
    /// Per-file content-aware state, keyed by the file's path. Populated on
    /// demand while the Content view is selected; cleared whenever a fresh
    /// snapshot lands, because the bytes it was built from are then history.
    pub(crate) content: std::collections::HashMap<String, ContentState>,
    /// Bumped with every snapshot. A content read carries the epoch it was
    /// dispatched under and may not install over a newer one.
    pub(crate) content_epoch: u64,
    /// The host instance the content states were read from. A reconnect keeps
    /// `host_id` but installs a new instance, and bytes read over the retired
    /// connection must not draw for the new one even when no snapshot has
    /// landed to bump [`Self::content_epoch`] yet. Weak, so an overlay left
    /// open on a disconnect does not keep the retired link alive.
    pub(crate) content_host: Option<std::sync::Weak<dyn lyrel_ui_base::host_ops::Host>>,
    /// The virtualised list the rows scroll in. Held across frames: it owns
    /// the scroll position, and the row heights gpui has measured.
    pub(crate) list: gpui_kit::ListState,
    /// The patch, flattened into one row per line — see
    /// [`crate::ui::diff_list`]. Rebuilt only when [`RowsKey`] changes.
    pub(crate) rows: Rc<Vec<DiffRow>>,
    rows_key: Option<RowsKey>,
    review: CodeReview,
    /// Per-overlay syntax-highlight cache for standard Git diffs and
    /// content-aware diffs; lazily populated per visible file and invalidated
    /// on theme or snapshot changes.
    pub(crate) highlight_cache:
        Rc<std::cell::RefCell<crate::ui::diff_highlight::DiffHighlightCache>>,
    measurement: Option<DiffMeasurement>,
    /// The repository epoch covered by the installed working-tree snapshot.
    /// Keep it while a refresh is in flight so content reads can still tell
    /// whether that snapshot is current.
    pub(crate) epoch: Option<u64>,
}

impl DiffOverlayState {
    fn is_scm_stale(&self, cx: &gpui_kit::App, snap: &DiffSnapshot) -> bool {
        self.epoch
            .is_some_and(|seen| scm_epoch(cx, self.host_id, &snap.root) != seen)
    }
}

struct DiffMeasurement {
    rem_size: Pixels,
    code_font: String,
    ui_font: SharedString,
}

impl DiffMeasurement {
    fn row_height(&self) -> Pixels {
        DIFF_LINE_H * (f32::from(self.rem_size) / 16.)
    }
}

/// Paints the full-window diff surface without inheriting workspace opacity.
/// The preset's solid or gradient design remains intact, but neither it nor
/// the plain theme fallback may reveal the OS backdrop through diff text.
fn diff_overlay_background(
    active: Option<&lyrel_ui_base::presets::ActiveBackground>,
    fallback: Hsla,
) -> Background {
    match active {
        Some(bg) => crate::ui::theme::window_background_opaque(bg),
        None => fallback.alpha(1.0).into(),
    }
}

impl LyrelApp {
    pub(crate) fn toggle_diff_overlay(
        &mut self,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_diff_overlay_at(host, cwd, None, window, cx)
    }

    pub(crate) fn toggle_diff_overlay_at(
        &mut self,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: PathBuf,
        focus: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The sidebar's `+N −M` is `diff --numstat HEAD`, so opening it has
        // to show the same span. The panel names its own source per group.
        self.open_diff_overlay(host, cwd, DiffSource::Head, focus, window, cx)
    }

    pub(crate) fn open_diff_overlay(
        &mut self,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: PathBuf,
        source: DiffSource,
        focus: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use lyrel_core::core::machine::{
            Axis,
            workbench::{WorkbenchBlock, WorkbenchLayoutOp},
        };

        if source == DiffSource::Staged {
            let matching = self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.diff_overlay.as_ref())
                .is_some_and(|view| {
                    view.host_id == host && view.cwd == cwd && view.source == source
                });
            if !matching {
                let id = uuid::Uuid::new_v4();
                let tab = self.tabs.get(self.tabs.active_index()).map(|tab| tab.id());
                let payload =
                    serde_json::json!({"tab": tab, "host": host.0, "cwd": cwd, "path": focus})
                        .to_string();
                let block = WorkbenchBlock::new("staged-diff".into(), payload);
                let next_cwd = cwd.clone();
                let next_focus = focus.clone();
                if self.edit_workbench_layout(
                    window,
                    cx,
                    move |layout| {
                        Some(WorkbenchLayoutOp::Split {
                            anchor: crate::ui::app::workbench_layout::first_leaf(layout),
                            id,
                            block,
                            axis: Axis::Horizontal,
                            first: false,
                        })
                    },
                    move |app, window, cx| {
                        app.open_diff_presentation(
                            Some(id),
                            host,
                            next_cwd,
                            DiffSource::Staged,
                            next_focus,
                            window,
                            cx,
                        );
                    },
                ) {
                    return;
                }
            }
        }
        self.open_diff_presentation(None, host, cwd, source, focus, window, cx);
    }

    fn open_diff_presentation(
        &mut self,
        block: Option<lyrel_core::core::machine::workbench::BlockId>,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: PathBuf,
        source: DiffSource,
        focus: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.tabs.active_index();
        let was_front = self
            .tabs
            .get_mut(active)
            .is_some_and(|tab| tab.reveal_diff());
        // The source belongs in this filter: an open worktree overlay reused
        // for a staged file would only move the focus, and go on showing the
        // unstaged patch under the staged file's name.
        match self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
            .filter(|o| o.cwd == cwd && o.host_id == host && o.source == source)
        {
            Some(o) if o.focus == focus && was_front => {
                self.close_diff_overlay(window, cx);
                return;
            }
            Some(o) => {
                o.focus = focus;
                // Another file is on screen now; the range belonged to the
                // one that left.
                o.selection = None;
                o.selecting = false;
                let handle = o.focus_handle.clone();
                window.focus(&handle, cx);
                cx.notify();
                return;
            }
            None => {}
        }
        self.mount_diff_presentation(active, true, block, host, cwd, source, focus, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mount_diff_presentation(
        &mut self,
        index: usize,
        foreground: bool,
        block: Option<lyrel_core::core::machine::workbench::BlockId>,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: PathBuf,
        source: DiffSource,
        focus: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if foreground {
            self.remember_active_pane(window, cx);
        }
        let focus_handle = cx.focus_handle();
        self.watch_document_status_focus(&focus_handle, window, cx);
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        tab.diff_overlay = Some(DiffOverlayState {
            block,
            host_id: host,
            cwd,
            source,
            focus_handle: focus_handle.clone(),
            // Every open starts at Loading until its own probe lands. The old
            // panel-snapshot seeding died with the panel that held a snapshot
            // per source; re-seeding would need the caller to carry one.
            load: DiffLoad::Loading,
            loading: false,
            expanded: HashMap::new(),
            focus,
            preview: None,
            preview_loading: None,
            selection: None,
            selecting: false,
            content: std::collections::HashMap::new(),
            content_epoch: 0,
            content_host: None,
            list: gpui_kit::ListState::new(0, gpui_kit::ListAlignment::Top, px(256.))
                .with_uniform_item_height(DIFF_LINE_H),
            rows: Rc::new(Vec::new()),
            rows_key: None,
            review: CodeReview::default(),
            highlight_cache: Rc::new(std::cell::RefCell::new(
                crate::ui::diff_highlight::DiffHighlightCache::default(),
            )),
            measurement: None,
            epoch: None,
        });
        if foreground {
            window.focus(&focus_handle, cx);
        }
        if index == self.tabs.active_index() {
            self.spawn_diff_probe(cx);
        }
        cx.notify();
    }

    /// Open (or refocus, or close — the same toggle as any other source) the
    /// overlay on a patch that did not come from git, with its snapshot.
    ///
    /// The snapshot names its own directory and source, which must be a
    /// [`DiffSource::Patch`]; the probe skips those, so the snapshot installed
    /// here is the only one the overlay will ever have.
    pub(crate) fn open_supplied_diff(
        &mut self,
        host: lyrel_ui_base::host_ops::HostId,
        snapshot: Arc<DiffSnapshot>,
        focus: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (cwd, source) = (snapshot.root.clone(), snapshot.source.clone());
        debug_assert!(source.is_supplied());
        self.open_diff_overlay(host, cwd.clone(), source.clone(), focus, window, cx);
        if let Some(overlay) = self
            .tabs
            .active_mut()
            .and_then(|t| t.diff_overlay.as_mut())
            .filter(|o| o.cwd == cwd && o.host_id == host && o.source == source)
            && !matches!(overlay.load, DiffLoad::Ready(_))
        {
            overlay.load = DiffLoad::Ready(snapshot);
            cx.notify();
        }
    }

    /// Which file the open overlay is focused on — for the row that asked,
    /// which means the *source* has to match too: a file staged and edited
    /// again sits in two panel groups, and only the row whose patch is
    /// actually on screen may draw itself selected.
    pub(crate) fn diff_overlay_focus(
        &self,
        host: lyrel_ui_base::host_ops::HostId,
        cwd: &std::path::Path,
        source: &crate::ui::scm::diff::DiffSource,
    ) -> Option<&str> {
        let overlay = self
            .tabs
            .get(self.tabs.active_index())?
            .diff_overlay
            .as_ref()?;
        (overlay.cwd == cwd && overlay.host_id == host && overlay.source == *source)
            .then_some(overlay.focus.as_deref())?
    }

    #[cfg(test)]
    pub(crate) fn mount_test_diff_overlay(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.active_mut() {
            tab.diff_overlay = Some(DiffOverlayState {
                block: None,
                host_id: lyrel_ui_base::host_ops::HostId::LOCAL,
                cwd: PathBuf::from("/repo"),
                source: DiffSource::Head,
                focus_handle: cx.focus_handle(),
                load: DiffLoad::Ready(Arc::new(DiffSnapshot::default())),
                loading: false,
                expanded: HashMap::new(),
                focus: None,
                preview: None,
                preview_loading: None,
                selection: None,
                selecting: false,
                content: HashMap::new(),
                content_epoch: 0,
                content_host: None,
                list: gpui_kit::ListState::new(0, gpui_kit::ListAlignment::Top, px(256.))
                    .with_uniform_item_height(DIFF_LINE_H),
                rows: Rc::new(Vec::new()),
                rows_key: None,
                review: CodeReview::default(),
                highlight_cache: Rc::new(std::cell::RefCell::new(
                    crate::ui::diff_highlight::DiffHighlightCache::default(),
                )),
                measurement: None,
                epoch: None,
            });
            tab.reveal_diff();
            cx.notify();
        }
    }

    pub(crate) fn close_diff_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use lyrel_core::core::machine::workbench::WorkbenchLayoutOp;
        let block = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.diff_overlay.as_ref())
            .and_then(|diff| diff.block);
        if let Some(id) = block
            && self.edit_workbench_layout(
                window,
                cx,
                move |layout| {
                    layout
                        .layout
                        .blocks
                        .contains_key(&id)
                        .then_some(WorkbenchLayoutOp::Close { id })
                },
                move |app, window, cx| {
                    if let Some(ix) = app.tabs.iter().position(|tab| {
                        tab.diff_overlay.as_ref().and_then(|diff| diff.block) == Some(id)
                    }) {
                        if ix == app.tabs.active_index() {
                            app.close_diff_presentation(window, cx);
                        } else if let Some(tab) = app.tabs.get_mut(ix) {
                            tab.diff_overlay = None;
                            cx.notify();
                        }
                    }
                },
            )
        {
            return;
        }
        self.close_diff_presentation(window, cx);
    }

    fn close_diff_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::tab::OverlayTop;

        let Some(tab) = self.tabs.active_mut() else {
            return;
        };
        let was_front = tab.document_front() == Some(OverlayTop::Diff);
        if let Some(closed) = tab.diff_overlay.take() {
            // A supplied PR patch explicitly returns to its detail, even
            // if the pane changed repository while the patch was open.
            if was_front
                && matches!(closed.source, DiffSource::Patch { .. })
                && let Some(detail) = tab.github_detail.as_ref()
            {
                window.focus(&detail.focus_handle, cx);
            } else {
                self.focus_previous_content(window, cx);
            }
            cx.notify();
        }
    }

    /// Begin a drag at `at`, in the column it was pressed in.
    fn start_diff_selection(
        &mut self,
        at: &RowAt,
        mode: DiffViewMode,
        side: Option<Side>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.tabs.active_index();
        let Some(overlay) = self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
        else {
            return;
        };
        overlay.selection = Some(DiffSelection {
            path: at.path.to_string(),
            mode,
            side,
            anchor: at.id,
            head: at.id,
        });
        overlay.selecting = true;
        let handle = overlay.focus_handle.clone();
        // Copying needs the overlay to hold the keyboard. Docked beside a
        // shell it often does not, and Ctrl+C would otherwise reach the pane
        // and interrupt whatever is running in it.
        window.focus(&handle, cx);
        cx.notify();
    }

    /// Extend the drag in flight to `at`.
    ///
    /// `held` is what the pointer is still pressing. A move with nothing held
    /// means the button came up somewhere the overlay never saw — over a pane,
    /// or outside the window — so the drag ends here rather than resuming the
    /// next time the pointer wanders back over a row.
    fn extend_diff_selection(
        &mut self,
        at: &RowAt,
        side: Option<Side>,
        held: Option<MouseButton>,
        cx: &mut Context<Self>,
    ) {
        let active = self.tabs.active_index();
        let Some(overlay) = self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
        else {
            return;
        };
        if !overlay.selecting {
            return;
        }
        if held != Some(MouseButton::Left) {
            overlay.selecting = false;
            cx.notify();
            return;
        }
        let Some(sel) = overlay.selection.as_mut() else {
            return;
        };
        if sel.path != at.path.as_ref() || sel.side != side || sel.head == at.id {
            return;
        }
        sel.head = at.id;
        cx.notify();
    }

    fn end_diff_selection(&mut self, cx: &mut Context<Self>) {
        let active = self.tabs.active_index();
        if let Some(overlay) = self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
            && overlay.selecting
        {
            overlay.selecting = false;
            cx.notify();
        }
    }

    /// Put the selected rows on the clipboard, as the file spells them.
    fn copy_diff_selection(&self, cx: &mut Context<Self>) {
        let Some(overlay) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.diff_overlay.as_ref())
        else {
            return;
        };
        let Some(sel) = overlay.selection.as_ref() else {
            return;
        };
        let text = if is_code_row(sel.anchor) {
            let Some(content) = overlay
                .content
                .get(&sel.path)
                .and_then(ContentState::active_code)
            else {
                return;
            };
            content.code.copy(sel)
        } else {
            let from_snapshot = match &overlay.load {
                DiffLoad::Ready(snap) => snap
                    .files
                    .iter()
                    .find(|f| f.path == sel.path)
                    .map(|f| f.hunks.as_slice()),
                _ => None,
            };
            let hunks = from_snapshot.or_else(|| match &overlay.preview {
                Some((held, Some(file))) if *held == sel.path => Some(file.hunks.as_slice()),
                _ => None,
            });
            let Some(hunks) = hunks else { return };
            sel.text(hunks)
        };
        if text.is_empty() {
            return;
        }
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
    }

    pub(crate) fn spawn_diff_probe(&mut self, cx: &mut Context<Self>) {
        let active = self.tabs.active_index();
        let Some(overlay) = self.tabs.get(active).and_then(|t| t.diff_overlay.as_ref()) else {
            return;
        };
        // A supplied patch has nothing to probe: git never had it.
        if overlay.source.is_supplied() {
            return;
        }
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, overlay.host_id)
        else {
            return;
        };
        self.spawn_diff_probe_for(host, overlay.cwd.clone(), overlay.source.clone(), cx);
    }

    pub(crate) fn spawn_diff_probe_for(
        &mut self,
        host: lyrel_ui_base::host_ops::SharedHost,
        cwd: PathBuf,
        source: DiffSource,
        cx: &mut Context<Self>,
    ) {
        // Never dispatch on a retired instance: the registry already holds a
        // different `SharedHost` under this id, so nothing the probe could
        // read would be allowed to land.
        if !lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host.id())
            .is_some_and(|current| Arc::ptr_eq(&current, &host))
        {
            return;
        }
        let key = DiffProbeKey::new(host.id(), &cwd, &source);
        for tab in self.tabs.iter_mut() {
            if let Some(overlay) = tab.diff_overlay.as_mut().filter(|o| key.matches(o)) {
                overlay.loading = true;
            }
        }
        if !matches!(
            self.diff_probes.request(&host, &cwd, &source),
            ProbeRequest::Spawn
        ) {
            return;
        }
        let epoch =
            has_live_repository(&source).then(crate::ui::scm::data::refresh_epoch_watermark);
        let probe_host = host.clone();
        cx.notify();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                let req = git_diff::DiffRequest {
                    source,
                    ..Default::default()
                };
                git_diff::probe_diff(h, &cwd, &req)
            },
            move |app, result, cx| {
                app.land_diff_probe(key, probe_host, epoch, result, cx);
            },
        );
    }

    /// Land a probe that finished on the background worker. The tracker
    /// decides whether the landing may install: a retired `SharedHost`, or a
    /// probe superseded by a reconnect, is dropped here — no snapshot, no
    /// in-flight state touched, no retry on a host the registry no longer
    /// holds. A probe that crossed a change to its repository cannot publish
    /// an older patch alongside content reads of the newer working tree.
    fn land_diff_probe(
        &mut self,
        key: DiffProbeKey,
        probe: lyrel_ui_base::host_ops::SharedHost,
        dispatched_at: Option<u64>,
        result: Option<DiffSnapshot>,
        cx: &mut Context<Self>,
    ) {
        let live = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, key.host_id);
        match self.diff_probes.complete(&key, &probe, live.as_ref()) {
            ProbeCompletion::Superseded => {
                // A newer host's probe already owns the key and answers
                // whatever this landing could have. Touching the overlay here
                // — even to clear `loading` — would tear up that probe's
                // in-flight state.
            }
            ProbeCompletion::Retired => {
                // No replacement probe is out and the host that could deliver
                // this answer is gone. Whatever is still waiting on the key
                // must be pointed at the live host or stopped from claiming
                // to load forever.
                self.retry_diff_probe(&key, live, cx);
            }
            ProbeCompletion::Deliver { follow_up } => {
                let epoch = dispatched_at.and_then(|_| {
                    result
                        .as_ref()
                        .map(|snap| scm_epoch(cx, key.host_id, &snap.root))
                });
                if matches!((epoch, dispatched_at), (Some(epoch), Some(start)) if epoch > start) {
                    self.retry_diff_probe(&key, live, cx);
                    return;
                }
                self.install_diff_snapshot(&key, result.map(Arc::new), epoch, cx);
                if let Some(next) = follow_up {
                    self.spawn_diff_probe_for(next, key.cwd, key.source, cx);
                }
            }
        }
    }

    /// Re-arm a read if an open overlay is still waiting for this key.
    fn retry_diff_probe(
        &mut self,
        key: &DiffProbeKey,
        live: Option<lyrel_ui_base::host_ops::SharedHost>,
        cx: &mut Context<Self>,
    ) {
        let waiting = self.tabs.iter().any(|tab| {
            tab.diff_overlay
                .as_ref()
                .is_some_and(|overlay| key.matches(overlay) && overlay.loading)
        });
        if !waiting {
            return;
        }
        match live {
            Some(live) => self.spawn_diff_probe_for(live, key.cwd.clone(), key.source.clone(), cx),
            None => {
                for tab in self.tabs.iter_mut() {
                    if let Some(overlay) = tab.diff_overlay.as_mut().filter(|o| key.matches(o)) {
                        overlay.loading = false;
                    }
                }
                cx.notify();
            }
        }
    }

    fn install_diff_snapshot(
        &mut self,
        key: &DiffProbeKey,
        snap: Option<Arc<DiffSnapshot>>,
        epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        // A diff read is a fresher answer to the question the sidebar's branch
        // and +N −N ask, and it is the one the reader is looking at. Hand the
        // branch and the numbers back before anything renders, or the row can
        // disagree with the overlay it just opened — and `maybe_refresh` reads
        // that disagreement as a reason to probe again.
        //
        // A read that failed is not an answer at all: its totals are whatever
        // got parsed before git gave up, usually zero. Publishing those wipes
        // the counts the sidebar already had right — the overlay says so in
        // words a few lines below, and the row would silently disagree.
        let mut landed = if let Some(snap) = snap.as_ref().filter(|s| !s.read_failed) {
            // Only a HEAD snapshot counts what the sidebar counts. A worktree
            // or staged patch is a smaller answer to a different question, and
            // a commit or a range is not about the working tree at all.
            let counts = matches!(snap.source, DiffSource::Head).then(|| snap.totals());
            let root = snap.root.clone();
            let branch = snap.branch.clone();
            cx.default_global::<crate::ui::scm::status_cache::GitStatusCache>();
            cx.update_global::<crate::ui::scm::status_cache::GitStatusCache, _>(|cache, _| {
                cache.note_diff_read(key.host_id, &root, &branch, counts)
            })
        } else {
            false
        };
        for tab in self.tabs.iter_mut() {
            let Some(overlay) = tab.diff_overlay.as_mut().filter(|o| key.matches(o)) else {
                continue;
            };
            overlay.loading = false;
            overlay.epoch = epoch;
            overlay.load = match &snap {
                Some(snap) => DiffLoad::Ready(Arc::clone(snap)),
                None => DiffLoad::NotARepo,
            };
            // A new snapshot restarts any untracked preview: the file may
            // have changed with the tree, and the re-read costs one file.
            overlay.preview = None;
            // The structural reads were of the versions this snapshot just
            // replaced. Bumping the epoch also fences late landings from
            // reads still out.
            overlay.content.clear();
            overlay.review = CodeReview::default();
            overlay.highlight_cache.borrow_mut().clear();
            overlay.content_epoch = overlay.content_epoch.wrapping_add(1);
            // The rows it was drawn against are gone. A range that survived
            // would keep its coordinates and quietly cover other code.
            overlay.selection = None;
            overlay.selecting = false;
            landed = true;
        }
        if landed {
            cx.notify();
        }
    }

    pub(crate) fn maybe_refresh_diff_overlay(&mut self, cx: &mut Context<Self>) {
        let Some(overlay) = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|t| t.diff_overlay.as_ref())
        else {
            return;
        };
        // A live probe checks the generation at landing, including changes
        // that arrive before its first snapshot resolves the repository root.
        if overlay.loading {
            return;
        }
        let stale = match &overlay.load {
            DiffLoad::Loading => true,
            DiffLoad::Ready(snap) => {
                overlay.is_scm_stale(cx, snap)
                    || (matches!(overlay.source, DiffSource::Head)
                        && cx
                            .try_global::<crate::ui::scm::status_cache::GitStatusCache>()
                            .and_then(|cache| cache.status_for(overlay.host_id, &overlay.cwd))
                            .is_some_and(|status| {
                                status.branch != snap.branch
                                    || (status.added, status.removed) != snap.totals()
                            }))
            }
            DiffLoad::NotARepo => false,
        };
        if stale {
            self.spawn_diff_probe(cx);
        }
    }

    pub(crate) fn render_diff_overlay(
        &mut self,
        chrome: DocumentChrome,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !chrome.is_dock()
            && self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|tab| tab.diff_overlay.as_ref())
                .is_some_and(|diff| diff.block.is_some())
        {
            return None;
        }
        self.spawn_untracked_preview_if_needed(cx);
        self.spawn_content_fetch_if_needed(cx);
        let rem_size = window.rem_size();
        let ui_font = &cx.theme().font_family;
        let overlay = self.tabs.active_mut()?.diff_overlay.as_mut()?;
        if overlay.measurement.as_ref().is_none_or(|held| {
            held.rem_size != rem_size
                || held.code_font != self.font_family
                || &held.ui_font != ui_font
        }) {
            let measurement = DiffMeasurement {
                rem_size,
                code_font: self.font_family.clone(),
                ui_font: ui_font.clone(),
            };
            overlay.list.remeasure_items(0..overlay.list.item_count());
            overlay
                .list
                .clone()
                .with_uniform_item_height(measurement.row_height());
            overlay.measurement = Some(measurement);
        }
        let inner = content_inner_mode(px(width));
        let body = self.sync_diff_rows(inner, cx)?;
        let overlay = self
            .tabs
            .get(self.tabs.active_index())?
            .diff_overlay
            .as_ref()?;

        let content = match body {
            DiffBody::Message(text) => self.diff_message(text, cx),
            DiffBody::Rows(snap) => self.diff_rows_list(overlay, snap, cx),
        };

        let header = self.diff_header(overlay, chrome, window, cx);
        let focus_handle = overlay.focus_handle.clone();

        let shell = v_flex();
        let shell = match chrome {
            DocumentChrome::Fill => shell
                .absolute()
                .inset_0()
                .occlude()
                // Opaque on purpose: this overlay covers the entire workspace,
                // so window translucency and backdrop material must stop here.
                .bg(diff_overlay_background(
                    cx.try_global::<lyrel_ui_base::presets::ActiveBackground>(),
                    cx.theme().background,
                ))
                // The opaque fill above covers the theme background image the
                // workspace root paints, so the overlay carries its own copy,
                // dimmed back to the strength it had when this overlay was
                // itself translucent.
                .children(crate::ui::app::overlay_surface_layers(cx)),
            // Docked, the column wrapper has already painted the surface this
            // sits on — the same one the right panel uses — and nothing behind
            // it needs stopping.
            DocumentChrome::Dock => shell.size_full().min_w_0(),
        };
        Some(
            shell
                .text_color(cx.theme().foreground)
                .track_focus(&focus_handle)
                .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    if ev.keystroke.key.as_str() == "escape" {
                        this.close_diff_overlay(window, cx);
                    }
                    // The overlay takes focus when a row is dragged, so this is
                    // the copy key for the selection that drag made — and only
                    // then: with nothing selected it falls through to whatever
                    // else the window binds it to.
                    let mods = ev.keystroke.modifiers;
                    if ev.keystroke.key.as_str() == "c" && mods.secondary(cx) && !mods.alt {
                        this.copy_diff_selection(cx);
                    }
                    if mods == gpui_kit::Modifiers::none()
                        && let Some(next) = match ev.keystroke.key.as_str() {
                            "n" => Some(true),
                            "p" => Some(false),
                            _ => None,
                        }
                        && this.step_code_change(next, window, cx)
                    {
                        cx.stop_propagation();
                    }
                }))
                // A drag that ends anywhere in the overlay ends here; one that
                // ends outside it is caught by the next move over a row, which
                // sees no button held.
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _window, cx| this.end_diff_selection(cx)),
                )
                .child(header)
                .child(content)
                .into_any_element(),
        )
    }

    fn diff_header(
        &self,
        overlay: &DiffOverlayState,
        chrome: DocumentChrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (branch, files, untracked, added, removed) = match &overlay.load {
            DiffLoad::Ready(s) => {
                let stats = s.stats();
                let (a, r) = stats.totals;
                (s.branch.clone(), s.files.len(), stats.untracked_count, a, r)
            }
            _ => (String::new(), 0, 0, 0, 0),
        };
        let mono = SharedString::from(self.font_family.clone());
        let subject = source_subject(&overlay.source, branch);
        let subject_takes_the_slack =
            chrome.is_dock() && !subject.is_rev && subject.label.is_none();
        let hover = gpui_kit::rgb(cx.global::<lyrel_ui_base::presets::Surfaces>().window.hover);
        let row = h_flex().id("diff-overlay-header").test_support();
        row.flex_shrink_0()
            .min_w_0()
            // Keep document header geometry aligned with its own content.
            .title_strip_row(HAIRLINE_W, hairline(cx))
            .pl(px(crate::ui::window_chrome::CONTENT_INSET))
            // The close tile is a notch smaller than the title bar's own, and
            // is pulled in by half the difference so its glyph stays on the
            // column every other trailing tile in the window is centred on.
            .pr(px(crate::ui::window_chrome::tile_trailing_inset()
                + (crate::ui::window_chrome::TILE_SIZE - CLOSE_TILE) / 2.))
            .gap_2()
            .items_center()
            .children(self.render_document_terminal_button(chrome, window, cx))
            .child(
                gpui_kit::svg()
                    .path(subject.icon)
                    .flex_shrink_0()
                    .size(px(13.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(if subject.is_rev {
                // A revision is an identifier, not a name: it belongs in the
                // same monospace the patch below it is set in.
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_size(rems(TEXT_MONO))
                    .font_weight(FontWeight::MEDIUM)
                    .font_family(self.font_family.clone())
                    .child(subject.text)
                    .into_any_element()
            } else {
                // Docked, this is the name that gives: the header has a
                // column's width rather than a window's, and a branch name that
                // refused to yield any of it pushed the view toggle and the
                // close tile off the end. It takes the slack the spacer below
                // would otherwise have — the same trade the label branch makes,
                // and for the same reason two `flex_1` siblings would split the
                // line and truncate the name with empty space beside it.
                div()
                    .when(subject_takes_the_slack, |d| d.flex_1().min_w_0().truncate())
                    .when(!subject_takes_the_slack, |d| {
                        d.min_w_0().flex_shrink(1.).truncate()
                    })
                    .text_size(rems(TEXT))
                    .font_weight(FontWeight::MEDIUM)
                    .child(subject.text)
                    .into_any_element()
            })
            // A faint neutral pill, the one the graph gives HEAD: the chip
            // qualifies the branch beside it rather than competing with it,
            // and the title bar spends no accent on anything.
            .when_some(subject.chip, |bar, text| {
                bar.child(info_chip(
                    text,
                    cx.theme().foreground.opacity(CHIP_FILL),
                    cx.theme().muted_foreground,
                    &mono,
                ))
            })
            // The subject takes the slack the spacer below would otherwise
            // have, which is why that one is skipped when a label is present:
            // two growing siblings split the line in half and the subject
            // would truncate with empty space beside it.
            //
            // `flex_auto` rather than `flex_1` for the shrinking half of that:
            // both grow the same, but `flex_1` bases the item at zero, and an
            // item based at zero has a scaled shrink factor of zero — it
            // absorbs none of a deficit and simply gets nothing, so the
            // subject would vanish first however high the others' shrink
            // factors were. Based at its content width it yields last, which
            // is the order the strip wants.
            .when_some(subject.label.as_ref(), |bar, label| {
                bar.child(
                    div()
                        .flex_auto()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(TEXT))
                        .child(SharedString::from(label.subject.clone())),
                )
                // Yields before the subject does, for the same reason the
                // path below it does: an author name is unbounded too, and of
                // the three things on this strip it is the one nobody reads
                // twice.
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(999.)
                        .truncate()
                        .text_size(rems(META))
                        .font_features(tabular())
                        .text_color(cx.theme().muted_foreground)
                        .child(label_byline(label, now_unix())),
                )
            })
            // The focused file's path is the only other thing on the strip
            // that grows without bound, and it used to refuse to yield any of
            // it: a header with a commit label already spends its slack on the
            // subject, so the path pushed the view switch and the close tile
            // off the end of a docked column and they were clipped away
            // mid-word. It shrinks now, ahead of the subject (`999.` against
            // the subject's `1.`) because a path has a second home one line
            // down in the file list and the subject has none — and it shrinks
            // head-first, so the filename is the last thing to go.
            .when_some(focused_name(overlay), |bar, name| {
                let (head, leaf) = lyrel_ui_base::path_display::split_path_leaf(&name);
                bar.child(
                    div().occlude().min_w_0().flex_shrink(999.).child(
                        h_flex()
                            .id("diff-overlay-unfocus")
                            .items_center()
                            .min_w_0()
                            .gap_1()
                            .h(CONTROL_H)
                            .pl(px(4.))
                            .pr(ROW_INSET)
                            .rounded(ROW_RADIUS)
                            .cursor_pointer()
                            .hover(|s| s.bg(hover))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                let active = this.tabs.active_index();
                                if let Some(overlay) = this
                                    .tabs
                                    .get_mut(active)
                                    .and_then(|t| t.diff_overlay.as_mut())
                                {
                                    overlay.focus = None;
                                    cx.notify();
                                }
                            }))
                            .child(
                                Icon::new(IconName::ChevronLeft)
                                    .small()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .text_size(rems(META_MONO))
                                    .font_family(self.font_family.clone())
                                    .child(div().min_w_0().flex_shrink(999.).truncate().child(head))
                                    .child(div().min_w_0().flex_shrink(1.).truncate().child(leaf)),
                            ),
                    ),
                )
            })
            .when(
                matches!(overlay.load, DiffLoad::Ready(_)) && overlay.focus.is_none(),
                |bar| {
                    let mut summary = t_plural(L10nKey::DiffChangedFiles, files, &[]);
                    if untracked > 0 {
                        summary.push_str(&t_plural(L10nKey::DiffUntrackedCount, untracked, &[]));
                    }
                    // The file count is the first thing a column drops: the
                    // same number is one line down, at the top of the list.
                    // The totals stay — they have no second home.
                    bar.when(!chrome.is_dock(), |bar| {
                        bar.child(
                            div()
                                // Fill can be narrower than this summary's
                                // intrinsic width. Yield the text slot before
                                // moving the existing switches offscreen.
                                .min_w_0()
                                .flex_shrink(999.)
                                .truncate()
                                .text_size(rems(META))
                                .font_features(tabular())
                                .text_color(cx.theme().muted_foreground)
                                .child(summary),
                        )
                    })
                    .when(added > 0, |bar| {
                        bar.child(
                            div()
                                .text_size(rems(META))
                                .font_features(tabular())
                                .text_color(cx.theme().success)
                                .child(format!("+{added}")),
                        )
                    })
                    .when(removed > 0, |bar| {
                        bar.child(
                            div()
                                .text_size(rems(META))
                                .font_features(tabular())
                                .text_color(cx.theme().danger)
                                .child(format!("−{removed}")),
                        )
                    })
                },
            )
            .when(
                overlay.loading && matches!(overlay.load, DiffLoad::Ready(_)),
                |bar| {
                    bar.child(
                        div()
                            .text_size(rems(META))
                            .text_color(cx.theme().muted_foreground)
                            .child(t(L10nKey::Refreshing)),
                    )
                },
            )
            .when(subject.label.is_none() && !subject_takes_the_slack, |bar| {
                bar.child(div().flex_1())
            })
            .when(view_mode(cx) == DiffViewMode::Content, |bar| {
                let button = |id, icon, label, next| {
                    Button::new(id)
                        .ghost()
                        .small()
                        .compact()
                        .icon(icon)
                        .tooltip(t(label))
                        .disabled(!overlay.review.has_stops())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.step_code_change(next, window, cx);
                        }))
                };
                bar.child(
                    h_flex()
                        .flex_shrink_0()
                        .child(button(
                            "diff-previous-change",
                            IconName::ChevronUp,
                            L10nKey::DiffPreviousChange,
                            false,
                        ))
                        .child(button(
                            "diff-next-change",
                            IconName::ChevronDown,
                            L10nKey::DiffNextChange,
                            true,
                        )),
                )
            })
            .when(view_mode(cx) == DiffViewMode::Content, |bar| {
                bar.child(self.content_preset_switch(cx))
            })
            .child(
                div()
                    .occlude()
                    .flex_shrink_0()
                    .child(self.diff_view_switch(window, cx)),
            )
            .when(overlay.block.is_none(), |bar| {
                bar.child(self.document_layout_switch(chrome, window, cx))
            })
            .when_some(
                overlay.block.and_then(|id| {
                    self.workbench_diff_position(id)
                        .map(|(anchor, before)| (id, anchor, before))
                }),
                |bar, (id, anchor, before)| {
                    let (icon, label) = if before {
                        (IconName::ArrowRight, L10nKey::WorkbenchMoveDiffRight)
                    } else {
                        (IconName::ArrowLeft, L10nKey::WorkbenchMoveDiffLeft)
                    };
                    bar.child(
                        div()
                            .id("workbench-move-diff")
                            .test_support()
                            .debug_selector(|| "workbench-move-diff".into())
                            .child(
                                Button::new("move")
                                    .small()
                                    .icon(Icon::new(icon))
                                    .ghost()
                                    .tooltip(t(label))
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.move_workbench_diff(id, anchor, !before, window, cx);
                                    })),
                            ),
                    )
                },
            )
            .child(
                div().occlude().flex_shrink_0().child(
                    crate::ui::window_chrome::chrome_tile_sized(
                        Button::new("diff-overlay-close").icon(Icon::new(IconName::Close)),
                        CLOSE_TILE,
                        crate::ui::tab_strip::RAIL_TILE_GLYPH,
                        false,
                        cx,
                    )
                    .rounded(px(crate::ui::tab_strip::RAIL_TILE_RADIUS))
                    .tooltip(t(L10nKey::DiffCloseTooltip))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_diff_overlay(window, cx);
                    })),
                ),
            )
    }

    /// The two views, as a drawn switch on the track the layout switch sits on.
    ///
    /// Text labels said "Split" and "Unified" in whatever language the interface
    /// is set to, in a row that carries no other words of its own, and the choice
    /// is a picture of the layout rather than a name for it. Same two answers, now
    /// the same two cells as Dock / Fill beside them — which has always been drawn
    /// rather than written, so the pair would have looked like two unrelated
    /// widgets sharing one strip.
    ///
    /// The tooltip still carries the words: a divider down a frame is not
    /// self-explanatory, and neither is a set of rules across one.
    fn diff_view_switch(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let current = view_mode(cx);
        let active_index = match current {
            DiffViewMode::Split => 0,
            DiffViewMode::Unified => 1,
            DiffViewMode::Content => 2,
        };
        let cell = |i: usize,
                    mode: DiffViewMode,
                    glyph: fn(gpui_kit::Hsla) -> AnyElement,
                    tip: L10nKey| {
            let live = mode == current;
            let ink = switch_ink(live, cx);
            switch_cell_sliding(
                ("diff-overlay-view-cell", i),
                glyph(ink),
                live,
                tip,
                cx.listener(move |this, _, _window, cx| {
                    this.update_config(cx, |cfg| cfg.diff_view = mode);
                }),
            )
        };
        switch_track_sliding(
            "diff-overlay-view",
            active_index,
            vec![
                cell(0, DiffViewMode::Split, glyph_split, L10nKey::DiffViewSplit),
                cell(
                    1,
                    DiffViewMode::Unified,
                    glyph_unified,
                    L10nKey::DiffViewUnified,
                ),
                cell(
                    2,
                    DiffViewMode::Content,
                    glyph_content,
                    L10nKey::DiffViewContent,
                ),
            ],
            window,
            cx,
        )
    }

    fn content_preset_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = content_preset(cx);
        let cell = |id: &'static str, preset, label| {
            let live = current == preset;
            div()
                .id(id)
                .test_support()
                .when(cfg!(test), |el| el.debug_selector(move || id.into()))
                .child(
                    Button::new(id)
                        .xsmall()
                        .label(t(label))
                        .map(|button| {
                            if live {
                                button.outline()
                            } else {
                                button.ghost()
                            }
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_config(cx, |cfg| cfg.diff_content_preset = preset);
                        })),
                )
                .into_any_element()
        };
        switch_track(
            "diff-content-preset",
            vec![
                cell(
                    "diff-preset-minimal",
                    DiffContentPreset::Minimal,
                    L10nKey::DiffContentMinimal,
                ),
                cell(
                    "diff-preset-full",
                    DiffContentPreset::Full,
                    L10nKey::DiffContentFull,
                ),
            ],
            cx,
        )
    }

    /// Dispatch the byte read behind an untracked file's preview, at most
    /// once per (path, snapshot). Runs from `render`, so the guards are the
    /// point: `preview` says the answer is in hand, `preview_loading` says it
    /// is on the way.
    fn spawn_untracked_preview_if_needed(&mut self, cx: &mut Context<Self>) {
        // The Content view reads its own bytes (both versions, structurally),
        // so the all-added line preview would only duplicate the read.
        if view_mode(cx) == DiffViewMode::Content {
            return;
        }
        let want = {
            let overlay = self
                .tabs
                .get(self.tabs.active_index())
                .and_then(|t| t.diff_overlay.as_ref());
            match overlay {
                Some(o) => match &o.load {
                    DiffLoad::Ready(snap) => {
                        untracked_focus(snap, o.focus.as_deref()).and_then(|path| {
                            let seen = o.preview.as_ref().is_some_and(|(held, _)| held == path)
                                || o.preview_loading.as_deref() == Some(path);
                            (!seen).then(|| (o.host_id, snap.root.clone(), path.to_string()))
                        })
                    }
                    _ => None,
                },
                None => None,
            }
        };
        let Some((host_id, root, path)) = want else {
            return;
        };
        let Some(host) = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id) else {
            return;
        };
        let active = self.tabs.active_index();
        if let Some(o) = self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
        {
            o.preview_loading = Some(path.clone());
        }
        let read_path = root.join(&path);
        let key_path = path.clone();
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                h.read_file(&read_path, MAX_PREVIEW_BYTES)
                    .ok()
                    .map(|bytes| {
                        Arc::new(git_diff::synthesize_added(
                            &path,
                            &bytes,
                            &git_diff::DiffBudget::SINGLE_FILE,
                        ))
                    })
            },
            move |this, file, cx| {
                let active = this.tabs.active_index();
                let Some(o) = this
                    .tabs
                    .get_mut(active)
                    .and_then(|t| t.diff_overlay.as_mut())
                    .filter(|o| o.host_id == host_id)
                else {
                    return;
                };
                if o.preview_loading.as_deref() == Some(key_path.as_str()) {
                    o.preview_loading = None;
                }
                o.preview = Some((key_path.clone(), file));
                cx.notify();
            },
        );
    }

    fn diff_message(&self, text: &'static str, cx: &Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_size(rems(TEXT))
            .text_color(cx.theme().muted_foreground)
            .child(text)
            .into_any_element()
    }

    /// The live host for this overlay, after invalidating content read from a
    /// previous connection to the same `HostId`.
    ///
    /// A reconnect replaces the registry instance without changing the id or
    /// necessarily landing a new snapshot. Bytes installed from the retired
    /// connection are the wrong generation even when the path and revision
    /// spell the same thing, so they are dropped and the epoch advances, which
    /// makes the next fetch ask the live host instead of reusing them.
    fn sync_content_host(
        &mut self,
        host_id: lyrel_ui_base::host_ops::HostId,
        cwd: &Path,
        source: &DiffSource,
        cx: &mut Context<Self>,
    ) -> Option<lyrel_ui_base::host_ops::SharedHost> {
        let live = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, host_id);
        let mut invalidated = false;
        for tab in self.tabs.iter_mut() {
            let Some(overlay) = tab
                .diff_overlay
                .as_mut()
                .filter(|o| o.host_id == host_id && o.cwd == cwd && o.source == *source)
            else {
                continue;
            };
            let retired = match (&live, overlay.content_host.as_ref()) {
                // A dead weak handle is the connection that went away, not a
                // licence to reuse its bytes on whatever replaced it.
                (Some(live), Some(read)) => match read.upgrade() {
                    Some(read) => !Arc::ptr_eq(&read, live),
                    None => true,
                },
                // Content that exists without a recorded connection was
                // explained while no host was live; a host coming back must
                // re-read rather than inherit those failures.
                (Some(_), None) => !overlay.content.is_empty(),
                (None, Some(_)) => true,
                (None, None) => false,
            };
            if retired {
                overlay.content.clear();
                overlay.review = CodeReview::default();
                overlay.highlight_cache.borrow_mut().clear();
                overlay.content_epoch = overlay.content_epoch.wrapping_add(1);
                invalidated = true;
            }
            overlay.content_host = live.as_ref().map(Arc::downgrade);
        }
        if invalidated {
            cx.notify();
        }
        live
    }

    /// Dispatch reads for expanded or focused files through the owning Host,
    /// once per snapshot. In the overview Git's binary hint defaults closed.
    ///
    /// Runs from `render`, so the guards are the point: a file with a state
    /// already in [`DiffOverlayState::content`] is either reading, ready, or
    /// explained, and none of those needs asking again. States that need no
    /// Host read (a patch-only comparison) are installed here immediately.
    fn spawn_content_fetch_if_needed(&mut self, cx: &mut Context<Self>) {
        if view_mode(cx) != DiffViewMode::Content {
            self.release_content_previews(cx);
            return;
        }
        let active = self.tabs.active_index();
        let Some((host_id, cwd, source)) = self
            .tabs
            .get(active)
            .and_then(|t| t.diff_overlay.as_ref())
            .map(|o| (o.host_id, o.cwd.clone(), o.source.clone()))
        else {
            return;
        };
        // A reconnect keeps the HostId and installs a new host instance.
        // Drop the bytes read over the old connection before deciding what
        // still needs a read, so this frame asks the live host and draws
        // nothing from the generation that left.
        let host = self.sync_content_host(host_id, &cwd, &source, cx);
        let Some(overlay) = self.tabs.get(active).and_then(|t| t.diff_overlay.as_ref()) else {
            return;
        };
        let DiffLoad::Ready(snap) = &overlay.load else {
            return;
        };
        if overlay.loading || overlay.is_scm_stale(cx, snap) {
            return;
        }
        let supplied = overlay.source.is_supplied();
        let focused = focused_file(snap, overlay);
        let oversized = focused.is_none() && snap.stats().oversized;

        struct Want {
            path: String,
            plan: Option<crate::ui::content_diff::FetchPlan>,
            status: FileStatus,
        }
        let mut wants: Vec<Want> = Vec::new();
        for (idx, file) in snap.files.iter().enumerate() {
            if focused.is_some_and(|f| f != idx) {
                continue;
            }
            // The row list stops at the render cap; reading both versions of
            // a file whose card is never drawn is work past the cap for
            // nothing.
            if focused.is_none() && idx >= MAX_RENDERED_FILES {
                break;
            }
            let non_text = non_text_hint(file);
            let expanded = if focused == Some(idx) {
                overlay.expanded.get(&file.path).copied().unwrap_or(true)
            } else {
                crate::ui::diff_list::file_expanded(file, &overlay.expanded, oversized || non_text)
            };
            if !expanded || overlay.content.contains_key(&file.path) {
                continue;
            }
            let old_path = file.old_path.clone().unwrap_or_else(|| file.path.clone());
            let plan = if supplied {
                None
            } else {
                plan_for(&overlay.source, &old_path, &file.path).map(|mut plan| {
                    plan.allow_non_text_budget = non_text;
                    plan
                })
            };
            wants.push(Want {
                path: file.path.clone(),
                plan,
                status: file.status,
            });
        }
        if let Some(path) = untracked_focus(snap, overlay.focus.as_deref())
            && !overlay.content.contains_key(path)
        {
            let plan = if supplied {
                None
            } else {
                plan_for(&overlay.source, path, path).map(|mut plan| {
                    // Git has no patch (and thus no hint) for this explicitly focused file.
                    plan.allow_non_text_budget = true;
                    plan
                })
            };
            wants.push(Want {
                path: path.to_string(),
                plan,
                status: FileStatus::Added,
            });
        }
        if wants.is_empty() {
            return;
        }

        let (host_id, cwd, source, epoch, root) = (
            overlay.host_id,
            overlay.cwd.clone(),
            overlay.source.clone(),
            overlay.content_epoch,
            snap.root.clone(),
        );
        // Decide the states that need no Host read, and mark the rest as
        // reading before anything is dispatched.
        let mut fetches: Vec<(String, crate::ui::content_diff::FetchPlan, FileStatus)> = Vec::new();
        {
            let Some(overlay) = self
                .tabs
                .get_mut(active)
                .and_then(|t| t.diff_overlay.as_mut())
                .filter(|o| o.host_id == host_id && o.source == source)
            else {
                return;
            };
            for want in wants {
                match want.plan {
                    None => {
                        overlay
                            .content
                            .insert(want.path, ContentState::Failed(ContentFailure::PatchOnly));
                    }
                    Some(plan) => {
                        overlay
                            .content
                            .insert(want.path.clone(), ContentState::Loading);
                        fetches.push((want.path, plan, want.status));
                    }
                }
            }
        }

        let Some(host) = host else {
            self.fail_content_reads(&source, &fetches, cx);
            return;
        };
        for (path, plan, status) in fetches {
            let key = ContentFetchKey {
                host: host_id,
                cwd: cwd.clone(),
                source: source.clone(),
                path,
                epoch,
            };
            if self.content_fetches.request(&host, &key) != ContentRequest::Spawn {
                continue;
            }
            let probe_host = host.clone();
            let read_root = root.clone();
            lyrel_ui_base::host_ops::HostOps::run(
                host.clone(),
                cx,
                move |h| fetch_content(h, &read_root, &plan, status),
                move |app, result, cx| app.land_content_fetch(key, probe_host, result, cx),
            );
        }
        cx.notify();
    }

    /// No live host can answer these reads: explain them instead of leaving
    /// the cards reading forever.
    fn fail_content_reads(
        &mut self,
        source: &DiffSource,
        fetches: &[(String, crate::ui::content_diff::FetchPlan, FileStatus)],
        cx: &mut Context<Self>,
    ) {
        let active = self.tabs.active_index();
        let Some(overlay) = self
            .tabs
            .get_mut(active)
            .and_then(|t| t.diff_overlay.as_mut())
            .filter(|o| o.source == *source)
        else {
            return;
        };
        for (path, _, _) in fetches {
            overlay.content.insert(
                path.clone(),
                ContentState::Failed(ContentFailure::ReadFailed),
            );
        }
        cx.notify();
    }

    /// Outside the Content view nothing draws the heavy previews, so every
    /// overlay retires them: picture/container presentations are the states
    /// counted against the 192 MiB preview budget, and keeping them while
    /// the user reads the line views would hide that memory. Light states
    /// stay — decoded code and failures still serve the line views and a
    /// quick return to Content. Each overlay that releases something bumps
    /// its epoch, fencing landings still in flight from the retired
    /// generation.
    fn release_content_previews(&mut self, cx: &mut Context<Self>) {
        let mut touched = false;
        for tab in self.tabs.iter_mut() {
            let Some(overlay) = tab.diff_overlay.as_mut() else {
                continue;
            };
            let before = overlay.content.len();
            overlay
                .content
                .retain(|_, state| state.preview_bytes(cx).is_none());
            if overlay.content.len() != before {
                overlay.content_epoch = overlay.content_epoch.wrapping_add(1);
                // Landings from the retired generation are fenced, so a read
                // still out would wait forever; the next Content frame asks
                // again.
                overlay
                    .content
                    .retain(|_, state| !matches!(state, ContentState::Loading));
                touched = true;
            }
        }
        if touched {
            cx.notify();
        }
    }

    /// Land one structural read: install it only if the reading host instance
    /// is still the live one, the overlay still shows the same source, and no
    /// newer snapshot has replaced the versions it read.
    fn land_content_fetch(
        &mut self,
        key: ContentFetchKey,
        probe: lyrel_ui_base::host_ops::SharedHost,
        result: Result<ContentResult, ContentFailure>,
        cx: &mut Context<Self>,
    ) {
        let live = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, key.host);
        let completion = self.content_fetches.complete(&key, &probe, live.as_ref());
        let mut touched = false;
        match completion {
            ContentCompletion::Superseded => return,
            ContentCompletion::Deliver => {
                let landed = crate::ui::content_diff::LandedContent::from_result(result);
                for tab in self.tabs.iter_mut() {
                    let Some(overlay) = tab.diff_overlay.as_mut().filter(|o| {
                        o.host_id == key.host && o.cwd == key.cwd && o.source == key.source
                    }) else {
                        continue;
                    };
                    if overlay.content_epoch != key.epoch {
                        continue;
                    }
                    if overlay.loading
                        || matches!(&overlay.load, DiffLoad::Ready(snap) if overlay.is_scm_stale(cx, snap))
                    {
                        overlay.content.remove(&key.path);
                        continue;
                    }
                    // Each overlay gets its own inspection entities over the
                    // shared immutable presentation.
                    let mut state = landed.instantiate(cx);
                    if let Some(bytes) = landed.preview_bytes() {
                        if overlay.expanded.get(&key.path) == Some(&false) {
                            overlay.content.remove(&key.path);
                            touched = true;
                            continue;
                        }
                        const PREVIEW_BYTES: usize = 192 * 1024 * 1024;
                        let retained: usize = overlay
                            .content
                            .iter()
                            .filter(|(path, _)| *path != &key.path)
                            .filter_map(|(_, state)| state.preview_bytes(cx))
                            .sum();
                        if retained + bytes > PREVIEW_BYTES {
                            if let ContentState::Svg { visual, .. } = &mut state {
                                *visual = Err(L10nKey::DiffPictureCacheLimit);
                            } else {
                                state = ContentState::Failed(ContentFailure::PictureCacheLimit);
                            }
                        }
                    }
                    overlay.content.insert(key.path.clone(), state);
                    touched = true;
                }
            }
            ContentCompletion::Retired => {
                // The host that could answer left. With a live replacement,
                // drop the state so the next frame asks it; without one, say
                // so instead of reading forever.
                for tab in self.tabs.iter_mut() {
                    let Some(overlay) = tab.diff_overlay.as_mut().filter(|o| {
                        o.host_id == key.host && o.cwd == key.cwd && o.source == key.source
                    }) else {
                        continue;
                    };
                    if overlay.content_epoch != key.epoch {
                        continue;
                    }
                    match live.is_some() {
                        true => {
                            overlay.content.remove(&key.path);
                        }
                        false => {
                            overlay.content.insert(
                                key.path.clone(),
                                ContentState::Failed(ContentFailure::ReadFailed),
                            );
                        }
                    }
                    touched = true;
                }
            }
        }
        if touched {
            cx.notify();
        }
    }

    /// Brings the active overlay's flattened rows up to date with what it is
    /// meant to be showing, and says what to draw.
    ///
    /// Called from `render`, so the [`RowsKey`] comparison is what keeps it
    /// cheap: flattening a twenty-thousand-line patch allocates a row per
    /// line, and nothing about that changes between two frames of scrolling.
    fn sync_diff_rows(&mut self, inner: DiffViewMode, cx: &mut Context<Self>) -> Option<DiffBody> {
        let mode = view_mode(cx);
        let active = self.tabs.active_index();
        let overlay = self.tabs.get_mut(active)?.diff_overlay.as_mut()?;

        let snap = match &overlay.load {
            DiffLoad::Loading => {
                return Some(DiffBody::Message(t(if overlay.loading {
                    L10nKey::DiffReading
                } else {
                    L10nKey::DiffReadFailed
                })));
            }
            DiffLoad::NotARepo => return Some(DiffBody::Message(t(L10nKey::DiffNotARepo))),
            DiffLoad::Ready(snap) if empty_snapshot(snap) && snap.read_failed => {
                return Some(DiffBody::Message(t(L10nKey::DiffReadFailed)));
            }
            DiffLoad::Ready(snap) if empty_snapshot(snap) => {
                return Some(DiffBody::Message(t(L10nKey::DiffWorkingTreeClean)));
            }
            DiffLoad::Ready(snap) => Arc::clone(snap),
        };

        // A focused *untracked* file has no patch in the snapshot. The line
        // views synthesize its card from the file's own bytes (`preview`);
        // the Content view reads both versions itself and draws code rows.
        let untracked = untracked_focus(&snap, overlay.focus.as_deref());
        let preview = match (mode, untracked) {
            (DiffViewMode::Content, _) => None,
            (_, Some(path)) => match &overlay.preview {
                Some((held, file)) if held == path => match file {
                    Some(file) => Some(Arc::clone(file)),
                    None => return Some(DiffBody::Message(t(L10nKey::DiffReadFailed))),
                },
                _ => return Some(DiffBody::Message(t(L10nKey::DiffReading))),
            },
            (_, None) => None,
        };

        // Forget a range the rows under it no longer answer to. The views
        // pair the same lines differently, so a row range drawn in one of them
        // points at other code in the other. Here rather than beside the
        // switch that flips the mode: this is the one place that knows which
        // rows are about to be drawn.
        //
        let file = |path: &str| {
            preview
                .as_deref()
                .filter(|f| f.path == path)
                .or_else(|| snap.files.iter().find(|f| f.path == path))
        };
        let drawn = |selection: &DiffSelection| match (mode, overlay.content.get(&selection.path)) {
            (DiffViewMode::Content, Some(state)) if state.code().is_some() => state
                .active_code()
                .filter(|_| is_code_row(selection.anchor))
                .map(|content| {
                    code_mode(
                        &content.code,
                        file(&selection.path)
                            .map_or(inner, |f| crate::ui::diff_list::file_mode(f, inner)),
                    )
                }),
            (
                DiffViewMode::Content,
                Some(ContentState::Picture(_) | ContentState::Container(_)),
            ) => None,
            (_, _) if is_code_row(selection.anchor) => None,
            (DiffViewMode::Content, Some(ContentState::Failed(ContentFailure::PatchOnly))) => {
                Some(DiffViewMode::Split)
            }
            (DiffViewMode::Content, _) => Some(
                file(&selection.path).map_or(inner, |f| crate::ui::diff_list::file_mode(f, inner)),
            ),
            (mode, _) => Some(
                file(&selection.path).map_or(mode, |f| crate::ui::diff_list::file_mode(f, mode)),
            ),
        };
        if overlay
            .selection
            .as_ref()
            .is_some_and(|s| Some(s.mode) != drawn(s))
        {
            overlay.selection = None;
            overlay.selecting = false;
        }

        let focused = focused_file(&snap, overlay);
        let from = RowsFrom {
            snap: &snap,
            preview: preview.as_ref(),
            mode,
            focused,
            oversized: focused.is_none() && snap.stats().oversized,
            expanded: &overlay.expanded,
            content: ContentViews {
                states: &overlay.content,
                inner,
                expanded_context: Some(&overlay.review.expanded),
            },
        };
        let stale = overlay
            .rows_key
            .as_ref()
            .is_none_or(|held| !held.describes(&from));
        if stale {
            let rows = match (mode, from.preview, untracked) {
                (DiffViewMode::Content, _, Some(path)) => match overlay.content.get(path) {
                    Some(state) => crate::ui::diff_list::content_preview_rows(
                        path,
                        state,
                        inner,
                        overlay.review.expanded.get(path),
                    ),
                    None => crate::ui::diff_list::content_preview_rows(
                        path,
                        &ContentState::Loading,
                        inner,
                        None,
                    ),
                },
                (_, Some(file), _) => crate::ui::diff_list::preview_rows(file, from.mode),
                _ => crate::ui::diff_list::build_rows(
                    from.snap,
                    from.expanded,
                    from.focused,
                    from.mode,
                    from.oversized,
                    &from.content,
                ),
            };
            let key = from.to_key();
            let height = overlay
                .measurement
                .as_ref()
                .map_or(DIFF_LINE_H, DiffMeasurement::row_height);
            let anchor = (mode == DiffViewMode::Content)
                .then(|| CodeAnchor::at_top(&overlay.list, &overlay.rows))
                .flatten();
            resync_list(&overlay.list, &overlay.rows, &rows, height);
            if let Some((anchor, offset_in_item)) = anchor
                && let Some(item_ix) = anchor.index(&rows)
            {
                overlay.list.scroll_to(gpui_kit::ListOffset {
                    item_ix,
                    offset_in_item,
                });
            }
            overlay.review.update_stops(&rows, &overlay.content);
            overlay.rows = Rc::new(rows);
            overlay.rows_key = Some(key);
        } else if let Some(held) = overlay.rows_key.as_mut() {
            held.retarget(&from);
        }
        Some(DiffBody::Rows(snap))
    }

    /// The rows, in the virtualised list that draws only the visible ones.
    fn diff_rows_list(
        &self,
        overlay: &DiffOverlayState,
        snap: Arc<DiffSnapshot>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = Rc::clone(&overlay.rows);
        let font = SharedString::from(self.font_family.clone());
        let app = cx.entity().downgrade();
        let list = overlay.list.clone();
        // The selection is read here, once a frame, rather than keyed into
        // `RowsKey`: it changes what a row *looks like*, not which rows there
        // are, and re-flattening the patch for every step of a drag is the
        // cost this list exists to avoid. `extend_diff_selection` notifies,
        // the view renders, and the list rebuilds the rows on screen from the
        // `Drag` this frame carries.
        let drag = Drag {
            sel: overlay.selection.clone().map(Rc::new),
            selecting: overlay.selecting,
        };
        let highlight_ctx = Rc::new(overlay.highlight_context(cx));
        let body = gpui_kit::list(list.clone(), move |ix, _window, cx| {
            #[cfg(all(test, unix))]
            row_probe::record();
            match rows.get(ix) {
                Some(row) => {
                    diff_row_element(row, ix, &drag, &highlight_ctx, &font, &snap, &app, cx)
                }
                // The list is spliced in step with `rows`, so this is
                // unreachable — and an empty row is a better answer to a bug
                // than an index panic in a paint.
                None => div().into_any_element(),
            }
        })
        .size_full()
        // Only the vertical padding: `List` lays every item out at its own
        // full width and puts it at its own left edge, so a horizontal
        // padding here would be silently ignored. The rows carry their own —
        // see `diff_row_element`.
        .py(px(LIST_INSET));
        // The bar reads the list's own height, and a list only counts the
        // rows it has measured. Left at that, a patch of any length would
        // report itself as one screen long and the thumb would fill the
        // track: a drag from top to bottom would travel one screen and stop,
        // on the one document in the app long enough to need the bar. The
        // rows below the fold are counted at `DIFF_LINE_H` until they are
        // laid out — `ListState::measure_all` would settle it exactly, by
        // laying out every row on the first frame, which is the cost this
        // whole list exists to avoid.
        lyrel_ui_base::scrollbar::with_vertical_scrollbar("diff-overlay-scrollbar", body, &list)
    }
}

/// Counts the rows the list actually built, so a test can tell that a patch of
/// any size costs the handful of rows on screen rather than all of them.
#[cfg(all(test, unix))]
pub(crate) mod row_probe {
    use std::cell::Cell;

    thread_local! {
        static BUILT: Cell<u64> = const { Cell::new(0) };
    }

    pub(crate) fn record() {
        BUILT.set(BUILT.get() + 1);
    }

    /// The count since the last call, and zero from here.
    pub(crate) fn take() -> u64 {
        BUILT.replace(0)
    }
}

/// What a row needs to take part in a drag, for the frame it is drawn in.
///
/// Read off the overlay once and moved into the list's item builder, so a step
/// of a drag costs a refcount bump rather than a walk of the patch.
struct Drag {
    sel: Option<Rc<DiffSelection>>,
    /// Whether a drag is in flight. Rows only listen for pointer movement
    /// while one is: a diff runs to thousands of rows, and a listener each is
    /// worth paying for during a drag and not otherwise.
    selecting: bool,
}

impl Drag {
    /// Whether the selection covers this cell. `side` names the column a split
    /// cell sits in, and is `None` for a unified row — a selection made in one
    /// column never lights up the other.
    fn covers(&self, at: &RowAt, side: Option<Side>) -> bool {
        self.sel
            .as_ref()
            .is_some_and(|sel| sel.covers(at.path.as_ref(), at.id, side))
    }

    /// Whether this row is inside the selection at all, whichever column the
    /// drag ran down. What decides whether the row offers to copy it.
    fn holds(&self, at: &RowAt) -> bool {
        self.sel
            .as_ref()
            .is_some_and(|sel| sel.covers(at.path.as_ref(), at.id, sel.side))
    }
}

/// What the overlay's scrolling area holds this frame.
enum DiffBody {
    Message(&'static str),
    /// The rows are in [`DiffOverlayState::rows`]; the snapshot rides along
    /// for the few rows whose text is derived from it.
    Rows(Arc<DiffSnapshot>),
}

/// What this frame would flatten its rows from, borrowed from the overlay.
struct RowsFrom<'a> {
    snap: &'a Arc<DiffSnapshot>,
    preview: Option<&'a Arc<FileDiff>>,
    mode: DiffViewMode,
    focused: Option<usize>,
    oversized: bool,
    expanded: &'a HashMap<String, bool>,
    content: ContentViews<'a>,
}

impl RowsFrom<'_> {
    fn to_key(&self) -> RowsKey {
        RowsKey {
            snap: Arc::clone(self.snap),
            preview: self.preview.cloned(),
            mode: self.mode,
            focused: self.focused,
            oversized: self.oversized,
            expanded: self.expanded.clone(),
            content: self.content.states.clone(),
            content_inner: self.content.inner,
        }
    }
}

/// What [`DiffOverlayState::rows`] was flattened from, kept so the next frame
/// can tell whether it would flatten the same rows again.
struct RowsKey {
    snap: Arc<DiffSnapshot>,
    preview: Option<Arc<FileDiff>>,
    mode: DiffViewMode,
    focused: Option<usize>,
    oversized: bool,
    expanded: HashMap<String, bool>,
    /// Ready comparisons retain their identity so newly loaded source text
    /// always produces matching row coordinates.
    content: HashMap<String, ContentState>,
    /// The layout the content rows were built for; a width bucket change
    /// rebuilds them.
    content_inner: DiffViewMode,
}

impl RowsKey {
    /// Whether the rows built from `from` would be the rows already held.
    ///
    /// The snapshot is compared by pointer first and by contents second: a
    /// probe that found nothing new still lands a fresh `Arc` over an equal
    /// snapshot, and rebuilding every row of the patch for that would undo the
    /// point of keeping them.
    ///
    /// The scalars go first so that the walk of the patch behind that second
    /// comparison is only ever paid to answer a question the cheap fields
    /// have not already answered.
    fn describes(&self, from: &RowsFrom<'_>) -> bool {
        self.mode == from.mode
            && self.focused == from.focused
            && self.oversized == from.oversized
            && self.content_inner == from.content.inner
            && self.expanded == *from.expanded
            && self.content == *from.content.states
            && self.same_preview(from)
            && (Arc::ptr_eq(&self.snap, from.snap) || self.snap == *from.snap)
    }

    /// The preview, by pointer and then by contents — a re-read of an
    /// untracked file lands a fresh `Arc` over bytes that did not change.
    fn same_preview(&self, from: &RowsFrom<'_>) -> bool {
        match (&self.preview, from.preview) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
            _ => false,
        }
    }

    /// Points the key at the `Arc`s this frame was asked about, having just
    /// found them equal to the ones held.
    ///
    /// Without this the key goes on holding the snapshot from the last
    /// *rebuild*, so every frame after a probe that found nothing new proves
    /// the two equal the long way — a walk of every line of the patch, once
    /// per wheel event, which is the cost this key exists to avoid.
    fn retarget(&mut self, from: &RowsFrom<'_>) {
        self.snap = Arc::clone(from.snap);
        self.preview = from.preview.cloned();
    }
}

/// Tells the list which rows changed, rather than that all of them did.
///
/// `ListState::reset` would drop the scroll position, so collapsing one file
/// would throw the reader back to the top of the tree. The rows either side of
/// an edit are untouched, so the shared prefix and suffix are kept and only
/// what is between them is spliced.
fn resync_list(list: &gpui_kit::ListState, old: &[DiffRow], new: &[DiffRow], height: Pixels) {
    let (replaced, with) = spliced_range(old, new);
    list.splice(replaced, with);
    // Splice creates unmeasured rows without a size hint; keep the lazy
    // extent estimate without laying out the rest of a large patch.
    list.clone().with_uniform_item_height(height);
}

/// Which of the old rows were replaced, and by how many new ones.
fn spliced_range(old: &[DiffRow], new: &[DiffRow]) -> (std::ops::Range<usize>, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    // Whatever is left of the shorter list once the shared head is off it —
    // the most the shared tail can be, and what keeps the two slices below in
    // step with each other.
    let rest = old.len().min(new.len()) - prefix;
    let suffix = old[old.len() - rest..]
        .iter()
        .rev()
        .zip(new[new.len() - rest..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (prefix..old.len() - suffix, new.len() - prefix - suffix)
}

/// How far a row's pill sits in from the edge of the list: the window's
/// `CONTENT_INSET`, the same 12px the rail and the right panel keep, and the
/// same inset the header's subject starts at.
const LIST_INSET: f32 = crate::ui::window_chrome::CONTENT_INSET;

/// The padding a row keeps inside its pill — the rail's 8px — so a hovered
/// row's fill reaches past its text on both sides. The overlay is a second
/// view of the Changes tab's list, and the two stopped looking like one app
/// when this one drew cards.
const ROW_INSET: Pixels = px(8.);

/// The height of a row that is a *file* rather than a line of one: the same
/// 26px the panel gives its file rows.
const FILE_ROW_H: Pixels = px(26.);

/// The radius on a row that lights up under the pointer: the 6px the Changes
/// tab's 26px rows use.
const ROW_RADIUS: Pixels = px(6.);

/// The header's pills — the view switch and the way back to the list — are
/// one row tall, so the title bar's controls are the list's rows in another
/// place rather than a smaller widget of their own.
const CONTROL_H: Pixels = FILE_ROW_H;

/// The header's close tile: the rail header's 26px tile, not the title bar's
/// 32. The diff header already carries a subject, a switch and a path; the
/// way out should be the quietest shape on it.
const CLOSE_TILE: f32 = crate::ui::tab_strip::RAIL_TILE;

/// The fill under a neutral chip, the same faint ink the graph's HEAD chip
/// wears.
const CHIP_FILL: f32 = 0.06;

/// A section label's line in the list — the untracked heading — at the
/// Changes tab's group-header height.
const GROUP_HEADER_H: Pixels = px(22.);

/// The width of every rule the diff views draw: the header's bottom edge,
/// the hunk breaks, the split view's centre and the unified gutter.
pub(crate) const HAIRLINE_W: Pixels = px(0.5);

/// The ink of those rules: a hairline at 8% of the foreground, which reads as
/// an edge on the window fill without ever drawing a box. Derived from the
/// foreground rather than `border`, the control-edge role, because a
/// half-pixel of a colour tuned for 1px outlines reads heavier than the rest
/// of the v4 chrome.
pub(crate) fn hairline(cx: &gpui_kit::App) -> Hsla {
    cx.theme().foreground.opacity(0.08)
}

/// Tabular figures for counts set in the interface face, so `+12 −3` and a
/// file count keep their width as they change. Mono text needs none of this.
pub(crate) fn tabular() -> gpui_kit::FontFeatures {
    gpui_kit::FontFeatures(Arc::new(vec![("tnum".to_string(), 1)]))
}

/// The height of one line of a patch, in either view.
///
/// Also what the list counts a row it has not laid out yet at. A list knows
/// only the rows it has measured, so without an estimate for the rest a patch
/// of any length reports itself as one screen long — and the scrollbar, which
/// reads that height, drags the reader one screen and stops. The file and hunk
/// rows are a few pixels taller, so the estimate runs a little short until
/// they have been measured; a diff is overwhelmingly its lines.
const DIFF_LINE_H: Pixels = px(19.);

/// The rule between one hunk and the last line of the one before it.
///
/// Barely there on purpose: with the cards gone it is the only line left in
/// the list, and it is separating two parts of one file rather than two
/// files. It is the header's hairline, so the view has one kind of line.
fn hunk_rule(cx: &gpui_kit::App) -> Hsla {
    hairline(cx)
}

impl DiffOverlayState {
    fn highlight_context(&self, cx: &gpui_kit::App) -> DiffHighlightContext {
        DiffHighlightContext {
            enabled: cx
                .try_global::<Config>()
                .map(|cfg| cfg.editor_diff_syntax_highlight)
                .unwrap_or(true),
            preset: content_preset(cx),
            theme: cx.theme().highlight_theme.clone(),
            cache: Rc::clone(&self.highlight_cache),
            preview: self
                .preview
                .as_ref()
                .and_then(|(_, file)| file.as_ref().map(Arc::clone)),
            content: self.content.clone(),
            arrival: self.review.arrival().cloned(),
        }
    }
}

struct DiffHighlightContext {
    enabled: bool,
    preset: DiffContentPreset,
    theme: Arc<gpui_kit::component::highlighter::HighlightTheme>,
    cache: Rc<std::cell::RefCell<crate::ui::diff_highlight::DiffHighlightCache>>,
    preview: Option<Arc<FileDiff>>,
    content: HashMap<String, ContentState>,
    arrival: Option<CodeAnchor>,
}

enum RowHighlights {
    None,
    Standard(Arc<crate::ui::diff_highlight::FileDiffHighlights>),
}

impl DiffHighlightContext {
    fn for_standard(&self, snap: &Arc<DiffSnapshot>, at: &RowAt) -> RowHighlights {
        if !self.enabled {
            return RowHighlights::None;
        }
        let file = self
            .preview
            .as_deref()
            .filter(|f| f.path == at.path.as_ref())
            .or_else(|| snap.files.iter().find(|f| f.path == at.path.as_ref()));
        let Some(file) = file else {
            return RowHighlights::None;
        };
        let snap_ptr = Arc::as_ptr(snap) as usize;
        let preview_ptr = self.preview.as_ref().map(|p| Arc::as_ptr(p) as usize);
        let hl = self
            .cache
            .borrow_mut()
            .standard_file(file, snap_ptr, preview_ptr, &self.theme);
        RowHighlights::Standard(hl)
    }

    fn for_content(&self, at: &RowAt) -> Option<CodeRowPaint<'_>> {
        let content = self.content.get(at.path.as_ref())?.active_code()?;
        let syntax = self.enabled.then(|| {
            self.cache
                .borrow_mut()
                .content_file(at.path.as_ref(), content, &self.theme)
        });
        Some(CodeRowPaint {
            code: &content.code,
            syntax,
            preset: self.preset,
            arrival: self
                .arrival
                .as_ref()
                .filter(|arrival| arrival.in_file(&at.path)),
        })
    }
}

impl RowHighlights {
    fn split_cell(
        &self,
        hunk: usize,
        cell: &SplitCell,
        side: Side,
    ) -> &[crate::ui::diff_highlight::HighlightRun] {
        match self {
            RowHighlights::None => &[],
            RowHighlights::Standard(hl) => hl.line_runs(hunk, cell.line, side),
        }
    }

    fn unified_row(
        &self,
        hunk: usize,
        row: &UnifiedRow,
    ) -> &[crate::ui::diff_highlight::HighlightRun] {
        match self {
            RowHighlights::None => &[],
            RowHighlights::Standard(hl) => {
                let side = match row.kind {
                    LineKind::Removed => Side::Old,
                    LineKind::Added | LineKind::Context => Side::New,
                };
                hl.line_runs(hunk, row.line, side)
            }
        }
    }
}

/// One row, inset the way every row in the list is.
#[allow(clippy::too_many_arguments)]
fn diff_row_element(
    row: &DiffRow,
    ix: usize,
    drag: &Drag,
    highlight_ctx: &DiffHighlightContext,
    font: &SharedString,
    snap: &Arc<DiffSnapshot>,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &mut gpui_kit::App,
) -> AnyElement {
    match row {
        // Stands in for the gap between the groups this list used to be a
        // flex column of.
        DiffRow::Gap => div().w_full().h(gpui_kit::rems(0.75)).into_any_element(),
        DiffRow::Oversized => padded(diff_oversized_notice(snap, cx)),
        DiffRow::FileHeader(head) => padded(diff_file_header(head, font, app, cx)),
        DiffRow::HunkHeader { text, leads } => padded(
            div()
                .w_full()
                .px(ROW_INSET)
                .py_1()
                .when(!leads, |h| {
                    h.mt_1().border_t(HAIRLINE_W).border_color(hunk_rule(cx))
                })
                .text_size(rems(META_MONO))
                .font_family(font.clone())
                .text_color(cx.theme().muted_foreground)
                .truncate()
                .child(text.clone())
                .into_any_element(),
        ),
        // The lines run the full width of the list. A diff is read as a
        // column of code, and code that is inset from both sides reads as a
        // quotation of itself.
        DiffRow::Split {
            row,
            at,
            patch_paint,
        } => {
            let hl = highlight_ctx.for_standard(snap, at);
            copy_menu(
                diff_split_row(row, at, drag, (&hl, patch_paint.as_deref()), font, app, cx),
                ix,
                at,
                drag,
                app,
            )
        }
        DiffRow::Unified { row, at } => {
            let hl = highlight_ctx.for_standard(snap, at);
            copy_menu(
                diff_unified_row(row, at, drag, &hl, font, app, cx),
                ix,
                at,
                drag,
                app,
            )
        }
        DiffRow::ContentSplit { at, .. } | DiffRow::ContentUnified { at, .. } => {
            let paint = highlight_ctx
                .for_content(at)
                .expect("code rows are built from a ready comparison");
            copy_menu(
                content_code_row(row, &paint, drag, font, app, cx),
                ix,
                at,
                drag,
                app,
            )
        }
        DiffRow::ContentDeclaration(signature) => padded(
            div()
                .w_full()
                .px(ROW_INSET)
                .py_1()
                .text_size(rems(META_MONO))
                .font_family(font.clone())
                .text_color(cx.theme().muted_foreground)
                .truncate()
                .child(signature.clone())
                .into_any_element(),
        ),
        DiffRow::ContentElided { path, pairs } => {
            padded(code_review::fold_button(path, pairs, app))
        }
        DiffRow::ContentStatus(key) if *key == L10nKey::DiffContentRemoteUnsupported => {
            let app_weak = app.clone();
            padded(
                h_flex()
                    .w_full()
                    .px(ROW_INSET)
                    .py_1()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(META))
                            .text_color(cx.theme().muted_foreground)
                            .child(t(*key).to_string()),
                    )
                    .child(
                        Button::new(("diff-content-update-remote-server", ix))
                            .ghost()
                            .xsmall()
                            .label(t(L10nKey::LspCapsuleUpdateRemoteServer))
                            .on_click(move |_, window, cx| {
                                let _ = app_weak.update(cx, |app, cx| {
                                    if let Some(host_id) = app
                                        .tabs
                                        .get(app.tabs.active_index())
                                        .and_then(|tab| tab.diff_overlay.as_ref())
                                        .map(|overlay| overlay.host_id)
                                    {
                                        app.update_remote_server_for_host(host_id, window, cx);
                                    }
                                });
                            }),
                    )
                    .into_any_element(),
            )
        }
        DiffRow::ContentStatus(key) => padded(note_row(t(*key).to_string(), cx)),
        DiffRow::ContentSvgSwitcher(path) => svg_view_switch(path, highlight_ctx, app, cx),
        DiffRow::ContentPicture(path) => {
            let Some(inspection) = highlight_ctx
                .content
                .get(path.as_ref())
                .and_then(ContentState::picture)
            else {
                unreachable!("picture row is built from a ready inspection");
            };
            padded(inspection.clone().into_any_element())
        }
        DiffRow::ContentContainer(path) => {
            let Some(ContentState::Container(inspection)) =
                highlight_ctx.content.get(path.as_ref())
            else {
                unreachable!("container row is built from a ready inspection");
            };
            padded(
                div()
                    .id(path.clone())
                    .w_full()
                    .child(inspection.clone())
                    .into_any_element(),
            )
        }
        DiffRow::Truncated(reason) => {
            let note = match reason {
                Truncation::PerFile => t_fmt(
                    L10nKey::DiffTruncatedPerFile,
                    &[("limit", &git_diff::MAX_LINES_PER_FILE.to_string())],
                ),
                Truncation::Budget => t(L10nKey::DiffTruncatedBudget).to_string(),
            };
            padded(note_row(note, cx))
        }
        DiffRow::MoreFiles { rest } => {
            padded(note_row(t_plural(L10nKey::DiffMoreFiles, *rest, &[]), cx))
        }
        // A section label, in the shape the Changes tab gives its group
        // headings: 11.5px, medium, muted, sentence case — small, quiet, and
        // carried by the space around it rather than a bar of its own.
        DiffRow::UntrackedHeader { total } => padded(
            div()
                .w_full()
                .flex()
                .items_center()
                .h(GROUP_HEADER_H)
                .px(ROW_INSET)
                .text_size(rems(HEADING))
                .font_weight(FontWeight::MEDIUM)
                .font_features(tabular())
                .text_color(cx.theme().muted_foreground)
                .child(t_plural(L10nKey::DiffUntrackedHeader, *total, &[]))
                .into_any_element(),
        ),
        DiffRow::Untracked { index, path } => {
            padded(diff_untracked_row(*index, path, font, app, cx))
        }
        DiffRow::MoreUntracked { rest } => padded(note_row(
            t_plural(L10nKey::DiffMoreUntracked, *rest, &[]),
            cx,
        )),
    }
}

/// The one place a copy is offered by name, on the rows that would be copied.
///
/// A drag says what will be copied; the menu says that copying is a thing you
/// can do. It hangs on the selected rows themselves because with the cards
/// gone there is no longer an element that owns a file's lines, and the
/// overlay root already carries the header's own menu — two of them over one
/// right-click would open two popups.
fn copy_menu(
    row: gpui_kit::Div,
    ix: usize,
    at: &RowAt,
    drag: &Drag,
    app: &gpui_kit::WeakEntity<LyrelApp>,
) -> AnyElement {
    if !drag.holds(at) {
        return row.into_any_element();
    }
    let app = app.clone();
    row.id(("diff-row-menu", ix))
        .context_menu(move |menu, _window, _cx| {
            menu.item(PopupMenuItem::new(t(L10nKey::DiffCopySelection)).on_click({
                let app = app.clone();
                move |_, _window, cx| {
                    app.update(cx, |this, cx| this.copy_diff_selection(cx)).ok();
                }
            }))
        })
        .into_any_element()
}

/// Wire one drawn row into the drag: a press starts a selection there, and
/// while one is in flight a move across the row extends it.
fn diff_row_drag<E: InteractiveElement + Styled>(
    el: E,
    at: &RowAt,
    side: Option<Side>,
    drag: &Drag,
    app: &gpui_kit::WeakEntity<LyrelApp>,
) -> E {
    // From the row, not the overlay's view: a new or deleted file draws
    // unified whatever the view (`diff_list::file_mode`).
    let mode = match side {
        Some(_) => DiffViewMode::Split,
        None => DiffViewMode::Unified,
    };
    // The I-beam is the only standing sign that this text can be taken;
    // nothing else about a row says so until one is dragged.
    let el = el.cursor_text().on_mouse_down(MouseButton::Left, {
        let (app, at) = (app.clone(), at.clone());
        move |_: &MouseDownEvent, window, cx| {
            app.update(cx, |this, cx| {
                this.start_diff_selection(&at, mode, side, window, cx);
            })
            .ok();
        }
    });
    if !drag.selecting {
        return el;
    }
    el.on_mouse_move({
        let (app, at) = (app.clone(), at.clone());
        move |ev: &MouseMoveEvent, _window, cx| {
            let held = ev.pressed_button;
            app.update(cx, |this, cx| {
                this.extend_diff_selection(&at, side, held, cx);
            })
            .ok();
        }
    })
}

/// The margin the file rows keep from the edge of the list.
fn padded(row: AnyElement) -> AnyElement {
    div()
        .w_full()
        .px(px(LIST_INSET))
        .child(row)
        .into_any_element()
}

fn svg_view_switch(
    path: &SharedString,
    context: &DiffHighlightContext,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let Some(ContentState::Svg {
        visual,
        show_visual,
        ..
    }) = context.content.get(path.as_ref())
    else {
        unreachable!("SVG switcher requires the dual presentation");
    };
    let cell = |id: &'static str, label, target| {
        let app = app.clone();
        let path = path.clone();
        div()
            .id(id)
            .test_support()
            .when(cfg!(test), |el| el.debug_selector(move || id.into()))
            .child(
                Button::new("action")
                    .xsmall()
                    .ghost()
                    .label(t(label))
                    .selected(*show_visual == target)
                    .disabled(target && visual.is_err())
                    .on_click(move |_, _, cx| {
                        app.update(cx, |this, cx| {
                            let active = this.tabs.active_index();
                            let Some(ContentState::Svg {
                                visual,
                                show_visual,
                                ..
                            }) = this
                                .tabs
                                .get_mut(active)
                                .and_then(|tab| tab.diff_overlay.as_mut())
                                .and_then(|overlay| overlay.content.get_mut(path.as_ref()))
                            else {
                                return;
                            };
                            if *show_visual != target && (!target || visual.is_ok()) {
                                *show_visual = target;
                                cx.notify();
                            }
                        })
                        .ok();
                    }),
            )
            .into_any_element()
    };
    padded(
        h_flex()
            .id((gpui_kit::ElementId::from("diff-svg-switch"), path.clone()))
            .child(switch_track(
                "diff-svg-view",
                vec![
                    cell("diff-svg-code", L10nKey::DiffSvgCode, false),
                    cell("diff-svg-visual", L10nKey::DiffSvgVisual, true),
                ],
                cx,
            ))
            .into_any_element(),
    )
}

/// An aside in the list's own voice — a cap that was hit, a tail that was not
/// drawn. Never a row you can act on, so never one that lights up.
fn note_row(text: String, cx: &gpui_kit::App) -> AnyElement {
    div()
        .w_full()
        .px(ROW_INSET)
        .py_1()
        .text_size(rems(META))
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

fn diff_oversized_notice(snap: &DiffSnapshot, cx: &gpui_kit::App) -> AnyElement {
    let stats = snap.stats();
    let text = t_fmt(
        L10nKey::DiffOversizedNotice,
        &[("summary", &oversized_summary(snap, &stats))],
    );
    // The row pill at rest, filled with the hover step: a notice sits in the
    // list's own shape, one quiet rung off the window, rather than in a card.
    let fill = gpui_kit::rgb(cx.global::<lyrel_ui_base::presets::Surfaces>().window.hover);
    div()
        .w_full()
        .px(ROW_INSET)
        .py_2()
        .rounded(rounding::ROW_RADIUS)
        .bg(fill)
        .text_size(rems(META))
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

fn diff_file_header(
    head: &FileHead,
    font: &SharedString,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().window;
    let hover = gpui_kit::rgb(sf.hover);
    let deco = deco_status(head.status);
    let (glyph, glyph_color) = (status_glyph(deco), status_color(deco, cx));
    let mut header = h_flex()
        .id(("diff-file-header", head.index))
        .w_full()
        .test_support()
        .items_center()
        .gap_2()
        .h(FILE_ROW_H)
        .px(ROW_INSET)
        .rounded(ROW_RADIUS)
        .when(head.expandable, |h| {
            let path = head.path.clone();
            let want = !head.expanded;
            let app = app.clone();
            h.cursor_pointer()
                .hover(|s| s.bg(hover))
                .on_click(move |_, _window, cx| {
                    let path = path.clone();
                    app.update(cx, |this, cx| {
                        let active = this.tabs.active_index();
                        if let Some(overlay) = this
                            .tabs
                            .get_mut(active)
                            .and_then(|t| t.diff_overlay.as_mut())
                        {
                            if !want
                                && matches!(
                                    overlay.content.get(&path),
                                    Some(
                                        ContentState::Picture(_)
                                            | ContentState::Container(_)
                                            | ContentState::Svg {
                                                visual: Ok(_) | Err(L10nKey::DiffPictureCacheLimit),
                                                ..
                                            }
                                            | ContentState::Failed(
                                                ContentFailure::PictureCacheLimit
                                            )
                                    )
                                )
                            {
                                overlay.content.remove(&path);
                            }
                            overlay.expanded.insert(path, want);
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .child(
                    Icon::new(if head.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size(px(crate::ui::window_chrome::TILE_GLYPH_XS))
                    .text_color(cx.theme().muted_foreground),
                )
        })
        // The status letter is the Changes tab's badge — same cell, weight
        // and ink — so M reads amber and A/U green here exactly as it does
        // one click away.
        .child(git_badge(glyph, glyph_color, font))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(TEXT_MONO))
                .font_family(font.clone())
                .text_color(gpui_kit::rgb(sf.text_resting))
                .child(head.shown_path.clone()),
        );
    if head.binary {
        header = header.child(
            div()
                .flex_shrink_0()
                .text_size(rems(META))
                .text_color(cx.theme().muted_foreground)
                .child(t(L10nKey::Binary)),
        );
    }
    if let Some(label) = head.magnitude.and_then(magnitude_label) {
        header = header.child(info_chip(
            t(label),
            cx.theme().muted,
            cx.theme().muted_foreground,
            font,
        ));
    }
    if head.added > 0 {
        header = header.child(
            div()
                .flex_shrink_0()
                .text_size(rems(META_MONO))
                .font_family(font.clone())
                .text_color(cx.theme().success)
                .child(format!("+{}", head.added)),
        );
    }
    if head.removed > 0 {
        header = header.child(
            div()
                .flex_shrink_0()
                .text_size(rems(META_MONO))
                .font_family(font.clone())
                .text_color(cx.theme().danger)
                .child(format!("−{}", head.removed)),
        );
    }
    header.into_any_element()
}

pub(super) fn magnitude_label(magnitude: ChangeMagnitude) -> Option<L10nKey> {
    Some(match magnitude {
        ChangeMagnitude::Unchanged => L10nKey::DiffContentUnchanged,
        ChangeMagnitude::LineEndingOnly => L10nKey::DiffContentLineEnding,
        ChangeMagnitude::WhitespaceOnly => L10nKey::DiffContentWhitespace,
        ChangeMagnitude::CommentOnly => L10nKey::DiffContentComment,
        ChangeMagnitude::FormattingOnly => L10nKey::DiffContentFormatting,
        ChangeMagnitude::MoveOnly => L10nKey::DiffContentMoveOnly,
        ChangeMagnitude::Edited => return None,
    })
}

pub(super) fn svg_failure_key(reason: SvgVisualFailure) -> L10nKey {
    match reason {
        SvgVisualFailure::DecodeFailed => L10nKey::DiffSvgVisualUnavailable,
        SvgVisualFailure::ExternalReference => L10nKey::DiffSvgExternalReference,
        SvgVisualFailure::SafetyLimit => L10nKey::DiffPictureSafetyLimit,
    }
}

fn content_preset(cx: &gpui_kit::App) -> DiffContentPreset {
    cx.try_global::<Config>()
        .map_or(DiffContentPreset::Minimal, |cfg| cfg.diff_content_preset)
}

struct CodeRowPaint<'a> {
    code: &'a CodeDiff,
    syntax: Option<Arc<crate::ui::diff_highlight::ContentDiffHighlights>>,
    preset: DiffContentPreset,
    arrival: Option<&'a CodeAnchor>,
}

impl CodeRowPaint<'_> {
    fn line_runs(
        &self,
        index: usize,
        side: Side,
        cx: &gpui_kit::App,
    ) -> crate::ui::diff_highlight::LineHighlights {
        let syntax = self.syntax.as_ref().map_or(&[][..], |syntax| {
            syntax.line_runs(Some((index + 1) as u32), side)
        });
        crate::ui::diff_highlight::content_runs(
            self.code.line(side, index),
            syntax,
            self.code.paint(self.preset, side, index),
            self.arrival.and_then(|arrival| {
                self.code
                    .move_range_in_line(arrival.move_id(side)?, side, index)
            }),
            cx,
        )
    }

    fn cell(
        &self,
        gutters: impl IntoIterator<Item = Option<usize>>,
        index: usize,
        side: Side,
        selected: bool,
        interaction: Option<(&RowAt, &gpui_kit::WeakEntity<LyrelApp>)>,
        cx: &gpui_kit::App,
    ) -> gpui_kit::Div {
        let role = self.code.paint(self.preset, side, index).role;
        let marker = match role {
            Some(PaintRole::Insert) => "+",
            Some(PaintRole::Delete) => "−",
            Some(PaintRole::Update) => "~",
            Some(PaintRole::Move) => "↔",
            None => "",
        };
        let ink = role.map(|role| role.color(cx));
        let arrived = interaction.is_some_and(|(at, _)| {
            self.arrival
                .is_some_and(|arrival| arrival.matches(at, side))
        });
        let wash = if selected {
            Some(cx.theme().selection)
        } else if arrived {
            Some(ink.unwrap_or(cx.theme().primary).opacity(0.24))
        } else {
            ink.map(|color| color.opacity(0.10))
        };
        let text = expand_tabs(self.code.line(side, index));
        let runs = self.line_runs(index, side, cx);
        let styled = gpui_kit::StyledText::new(text).with_highlights(runs);
        let moves = self.code.moves(side, index);
        h_flex()
            .flex_1()
            .min_w_0()
            .items_start()
            .min_h(rems(19. / 16.))
            .when_some(wash, |cell, wash| cell.bg(wash))
            .children(gutters.into_iter().map(|line| {
                h_flex()
                    .flex_shrink_0()
                    .w(px(42.))
                    .justify_end()
                    .pr_1p5()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        line.map(|index| (index + 1).to_string())
                            .unwrap_or_default(),
                    )
            }))
            .child(
                div()
                    .h(rems(19. / 16.))
                    .flex_shrink_0()
                    .w(px(14.))
                    .text_center()
                    .text_color(ink.unwrap_or(cx.theme().muted_foreground))
                    .child(marker),
            )
            .child(div().flex_1().min_w_0().whitespace_normal().child(styled))
            .when_some(
                interaction.filter(|_| !moves.is_empty()),
                |cell, (at, app)| {
                    cell.child(
                        v_flex()
                            .flex_shrink_0()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .children(
                                moves
                                    .iter()
                                    .map(|&jump| code_review::move_button(at, side, jump, app)),
                            ),
                    )
                },
            )
    }
}

pub(super) fn member_code_row(
    code: &CodeDiff,
    pair: usize,
    syntax: Option<Arc<crate::ui::diff_highlight::ContentDiffHighlights>>,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    let paint = CodeRowPaint {
        code,
        syntax,
        preset: content_preset(cx),
        arrival: None,
    };
    let lines = code.pairs()[pair];
    let cell = |line, side| {
        let cell = match line {
            Some(index) => paint.cell([line], index, side, false, None, cx),
            None => div().flex_1().min_w_0().bg(cx.theme().muted.opacity(0.3)),
        };
        #[cfg(test)]
        let cell = cell
            .id((
                match side {
                    Side::Old => "diff-member-code-old",
                    Side::New => "diff-member-code-new",
                },
                pair,
            ))
            .test_support()
            .when_some(line, |cell, index| {
                let runs = code.paint(paint.preset, side, index).spans.len();
                cell.debug_selector(move || {
                    format!("diff-member-code-{side:?}-{index}-spans-{runs}")
                })
            });
        cell
    };
    let editor_size = lyrel_ui_base::presentation::editor_font_size(cx);
    let row_line_height = editor_size * (19. / 13.);
    h_flex()
        .w_full()
        .pr_4()
        .items_stretch()
        .text_size(editor_size)
        .line_height(row_line_height)
        .font_family(lyrel_ui_base::presentation::editor_font_family(cx))
        .child(cell(lines.old, Side::Old))
        .child(div().flex_shrink_0().w(HAIRLINE_W).bg(hunk_rule(cx)))
        .child(cell(lines.new, Side::New))
}

fn content_code_row(
    row: &DiffRow,
    paint: &CodeRowPaint<'_>,
    drag: &Drag,
    font: &SharedString,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    let editor_size = lyrel_ui_base::presentation::editor_font_size(cx);
    let row_line_height = editor_size * (19. / 13.);
    let outer = h_flex()
        .w_full()
        // The overlay scrollbar sits above this edge. Reserve its lane so
        // the trailing jump target remains clickable on long comparisons.
        .pr_4()
        .min_h(row_line_height)
        .items_stretch()
        .text_size(editor_size)
        .line_height(row_line_height)
        .font_family(font.clone());
    match row {
        DiffRow::ContentSplit { old, new, at } => {
            let cell = |line, side| {
                let selected = drag.covers(at, Some(side));
                let cell = if let Some(index) = line {
                    paint.cell([line], index, side, selected, Some((at, app)), cx)
                } else {
                    div().flex_1().min_w_0().bg(if selected {
                        cx.theme().selection
                    } else {
                        cx.theme().muted.opacity(0.3)
                    })
                };
                let cell = diff_row_drag(cell, at, Some(side), drag, app);
                #[cfg(test)]
                let cell = cell
                    .id((
                        SharedString::from(format!("diff-code-{}-{side:?}", at.path)),
                        at.id.row,
                    ))
                    .test_support()
                    .when_some(line, |cell, index| {
                        cell.debug_selector(move || format!("diff-code-{side:?}-{index}"))
                    });
                cell
            };
            outer
                .child(cell(*old, Side::Old))
                .child(div().flex_shrink_0().w(HAIRLINE_W).bg(hunk_rule(cx)))
                .child(cell(*new, Side::New))
        }
        DiffRow::ContentUnified {
            old,
            new,
            side,
            single_side,
            at,
        } => {
            let index = match side {
                Side::Old => old,
                Side::New => new,
            }
            .expect("a unified code row carries its source line");
            let selected = drag.covers(at, None);
            let cell = if *single_side {
                paint.cell([Some(index)], index, *side, selected, Some((at, app)), cx)
            } else {
                paint.cell([*old, *new], index, *side, selected, Some((at, app)), cx)
            };
            let cell = diff_row_drag(cell, at, None, drag, app);
            #[cfg(test)]
            let cell = {
                let side = *side;
                cell.id((at.path.clone(), at.id.row))
                    .test_support()
                    .debug_selector(move || format!("diff-code-{side:?}-{index}"))
            };
            outer.child(cell)
        }
        _ => unreachable!("only code lines have semantic paint"),
    }
}

// An untracked file has no patch in the snapshot, so it cannot be expanded in
// place the way the files above it are — its contents are read one file at a
// time and shown on their own. The row asks for that read, which until now
// only the Source Control panel could: in the overlay these rows were the only
// files in a list of files that did nothing when clicked.
fn diff_untracked_row(
    index: usize,
    path: &str,
    font: &SharedString,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().window;
    let hover = gpui_kit::rgb(sf.hover);
    let for_focus = path.to_string();
    let app = app.clone();
    h_flex()
        .id(("diff-untracked", index))
        .w_full()
        .items_center()
        .gap_2()
        .h(FILE_ROW_H)
        .px(ROW_INSET)
        .rounded(ROW_RADIUS)
        .cursor_pointer()
        .hover(|s| s.bg(hover))
        .on_click(move |_, window, cx| {
            let for_focus = for_focus.clone();
            app.update(cx, |this, cx| {
                let Some((host, cwd, source)) = this
                    .tabs
                    .get(this.tabs.active_index())
                    .and_then(|t| t.diff_overlay.as_ref())
                    .map(|o| (o.host_id, o.cwd.clone(), o.source.clone()))
                else {
                    return;
                };
                this.open_diff_overlay(host, cwd, source, Some(for_focus), window, cx);
            })
            .ok();
        })
        .child(git_badge(
            status_glyph(DecoStatus::Untracked),
            status_color(DecoStatus::Untracked, cx),
            font,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(rems(TEXT_MONO))
                .font_family(font.clone())
                .text_color(gpui_kit::rgb(sf.text_resting))
                .child(path.to_string()),
        )
        .into_any_element()
}

fn diff_split_row(
    row: &SplitRow,
    at: &RowAt,
    drag: &Drag,
    highlights: (
        &RowHighlights,
        Option<&[crate::ui::diff_code::LinePaint; 2]>,
    ),
    font: &SharedString,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    h_flex()
        .w_full()
        .h(DIFF_LINE_H)
        .items_stretch()
        .text_xs()
        .font_family(font.clone())
        .child(diff_split_cell(
            row.left.as_ref(),
            Side::Old,
            at,
            drag,
            (highlights.0, highlights.1.map(|paint| &paint[0])),
            app,
            cx,
        ))
        .child(div().flex_shrink_0().w(HAIRLINE_W).bg(hunk_rule(cx)))
        .child(diff_split_cell(
            row.right.as_ref(),
            Side::New,
            at,
            drag,
            (highlights.0, highlights.1.map(|paint| &paint[1])),
            app,
            cx,
        ))
}

fn diff_split_cell(
    cell: Option<&SplitCell>,
    side: Side,
    at: &RowAt,
    drag: &Drag,
    highlights: (&RowHighlights, Option<&crate::ui::diff_code::LinePaint>),
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> AnyElement {
    let base = h_flex().flex_1().min_w_0().h_full().items_center();
    let Some(cell) = cell else {
        // Blank, but still this row's half of this column. Left inert it is a
        // dead band under the pointer — no I-beam, a press that starts
        // nothing, and a range that visibly stops at the padding and resumes
        // below it. A one-sided change is the ordinary shape of a diff, so
        // that band runs down most of one column.
        let fill = match drag.covers(at, Some(side)) {
            true => cx.theme().selection,
            false => cx.theme().muted.opacity(0.3),
        };
        return diff_row_drag(base, at, Some(side), drag, app)
            .bg(fill)
            .into_any_element();
    };
    let (marker, tint) = match (cell.changed, side) {
        (true, Side::Old) => ("−", Some(cx.theme().danger.opacity(0.12))),
        (true, Side::New) => ("+", Some(cx.theme().success.opacity(0.12))),
        (false, _) => (" ", None),
    };
    // A selected cell wears the theme's selection colour in place of its own
    // wash, the way selected text does anywhere else. The `+`/`−` in front of
    // the code still says which side of the change it is.
    let fill = match drag.covers(at, Some(side)) {
        true => Some(cx.theme().selection),
        false => tint,
    };
    let prefix_bytes = marker.len() + 1;
    let rendered = format!("{marker} {}", cell.text);
    let syntax = highlights.0.split_cell(at.id.hunk, cell, side);
    let paint_runs = highlights
        .1
        .map(|paint| patch_line_runs(cell, syntax, paint, cx));
    let runs = paint_runs.as_deref().unwrap_or(syntax);
    let styled_text =
        crate::ui::diff_highlight::build_styled_diff_text(rendered, runs, prefix_bytes);
    diff_row_drag(base, at, Some(side), drag, app)
        .when_some(fill, |row, bg| row.bg(bg))
        .child(
            h_flex()
                .flex_shrink_0()
                .w(px(42.))
                .justify_end()
                .pr_1p5()
                .text_color(cx.theme().muted_foreground)
                .child(cell.no.map(|n| n.to_string()).unwrap_or_default()),
        )
        .child(div().flex_1().min_w_0().truncate().child(styled_text))
        .into_any_element()
}

fn patch_line_runs(
    cell: &SplitCell,
    syntax: &[crate::ui::diff_highlight::HighlightRun],
    paint: &crate::ui::diff_code::LinePaint,
    cx: &gpui_kit::App,
) -> crate::ui::diff_highlight::LineHighlights {
    crate::ui::diff_highlight::content_runs(&cell.text, syntax, paint, None, cx)
}

/// One line of the unified view.
///
/// Every measurement it shares with [`diff_split_cell`] is shared on purpose —
/// the same 19px row, the same `text_xs` in the same family, and above all the
/// same `0.12` wash behind an addition and a removal. The two views are one
/// diff seen twice; a different green would read as a different thing.
///
/// What differs is forced by the shape. The line numbers get 34px a side
/// rather than 42 (there are two gutters here in front of one column of text,
/// not one in front of each), and the `+`/`−` gets a column of its own rather
/// than riding in the text: with three kinds of line stacked in one column, an
/// inlined marker would leave the context lines' code starting two characters
/// left of everything else.
fn diff_unified_row(
    row: &UnifiedRow,
    at: &RowAt,
    drag: &Drag,
    highlights: &RowHighlights,
    font: &SharedString,
    app: &gpui_kit::WeakEntity<LyrelApp>,
    cx: &gpui_kit::App,
) -> gpui_kit::Div {
    let (marker_color, tint) = match row.kind {
        LineKind::Added => (cx.theme().success, Some(cx.theme().success.opacity(0.12))),
        LineKind::Removed => (cx.theme().danger, Some(cx.theme().danger.opacity(0.12))),
        LineKind::Context => (cx.theme().muted_foreground, None),
    };
    let gutter = |no: Option<u32>| {
        h_flex()
            .flex_shrink_0()
            .w(px(34.))
            .justify_end()
            .pr_1p5()
            .text_color(cx.theme().muted_foreground)
            .child(no.map(|n| n.to_string()).unwrap_or_default())
    };
    let fill = match drag.covers(at, None) {
        true => Some(cx.theme().selection),
        false => tint,
    };
    let runs = highlights.unified_row(at.id.hunk, row);
    let styled_text = crate::ui::diff_highlight::build_styled_diff_text(row.text.clone(), runs, 0);
    diff_row_drag(h_flex(), at, None, drag, app)
        .w_full()
        .h(DIFF_LINE_H)
        .items_center()
        .text_xs()
        .font_family(font.clone())
        .when_some(fill, |line, bg| line.bg(bg))
        .child(gutter(row.old))
        .child(gutter(row.new))
        // The split view's centre rule, in the one place it still means the
        // same thing: everything left of it is a number, everything right of
        // it is the file.
        .child(
            div()
                .flex_shrink_0()
                .w(HAIRLINE_W)
                .h_full()
                .bg(hunk_rule(cx)),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(12.))
                .text_center()
                .text_color(marker_color)
                .child(unified_marker(row.kind)),
        )
        .child(div().flex_1().min_w_0().truncate().child(styled_text))
}

/// Which layout the overlay draws. One setting for the window, not one per
/// overlay: VS Code's `diffEditor.renderSideBySide` is global for the same
/// reason — re-picking on every open is a chore, not a choice.
fn view_mode(cx: &gpui_kit::App) -> DiffViewMode {
    cx.try_global::<Config>()
        .map(|cfg| cfg.diff_view)
        .unwrap_or_default()
}

/// The width below which the content-aware view folds its paired columns into
/// a single sequence. A docked diff is often half a window wide; below this
/// each of two columns would be too narrow to read code in.
const CONTENT_PAIRED_MIN_WIDTH: Pixels = px(560.);

/// Which layout a content-aware block's inner lines use: the paired view when
/// the surface can carry two columns, a single sequence otherwise. `width` is
/// the surface the overlay actually occupies — the document column's when
/// docked, the body area's when filling — never the window's, which counts
/// the side panels the overlay does not cover.
fn content_inner_mode(width: Pixels) -> DiffViewMode {
    match f32::from(width) >= f32::from(CONTENT_PAIRED_MIN_WIDTH) {
        true => DiffViewMode::Split,
        false => DiffViewMode::Unified,
    }
}

/// The change column. `−` is U+2212, matching the split view: the ASCII hyphen
/// is narrower than `+` and the two columns would not line up.
fn unified_marker(kind: LineKind) -> &'static str {
    match kind {
        LineKind::Added => "+",
        LineKind::Removed => "−",
        LineKind::Context => "",
    }
}

/// The git status letter and colour every part of the app agrees on.
///
/// `Copied` and `TypeChanged` have no decoration of their own — porcelain v2's
/// index folds them the same way — so they take the nearest one rather than
/// inventing a `C` and a `T` that appear in the overlay and nowhere else.
pub(crate) fn deco_status(status: FileStatus) -> DecoStatus {
    match status {
        FileStatus::Added => DecoStatus::Added,
        FileStatus::Modified => DecoStatus::Modified,
        FileStatus::Deleted => DecoStatus::Deleted,
        FileStatus::Renamed | FileStatus::Copied => DecoStatus::Renamed,
        FileStatus::TypeChanged => DecoStatus::Modified,
        FileStatus::Unmerged => DecoStatus::Conflict,
    }
}

/// The current epoch for a repository, or 0 where nothing has ever bumped one.
/// Zero is the same value a never-touched repository reports, so an overlay
/// that reads it before the global exists simply never looks stale.
fn scm_epoch(cx: &gpui_kit::App, host: lyrel_ui_base::host_ops::HostId, root: &Path) -> u64 {
    cx.try_global::<crate::ui::scm::data::ScmData>()
        .map(|data| data.epoch(host, root))
        .unwrap_or(0)
}

fn has_live_repository(source: &DiffSource) -> bool {
    matches!(
        source,
        DiffSource::Head | DiffSource::Worktree | DiffSource::Staged
    )
}

impl DiffProbeKey {
    fn matches(&self, overlay: &DiffOverlayState) -> bool {
        overlay.host_id == self.host_id && overlay.cwd == self.cwd && overlay.source == self.source
    }
}

/// What the header calls the patch it is showing.
struct SourceSubject {
    icon: &'static str,
    text: String,
    /// Set only where the branch name alone would be ambiguous.
    chip: Option<&'static str>,
    is_rev: bool,
    /// What the commit is *about*, where whoever opened it knew. An object id
    /// is an address, not a name, and a header with nothing but eight hex
    /// digits leaves the reader to remember which commit that was.
    label: Option<CommitLabel>,
}

fn source_subject(source: &DiffSource, branch: String) -> SourceSubject {
    let branch_of = |chip| SourceSubject {
        icon: "icons/git-branch.svg",
        text: branch.clone(),
        chip,
        is_rev: false,
        label: None,
    };
    match source {
        // Worktree and Head are both "the branch, right now"; the header for
        // them is what it has always been.
        DiffSource::Worktree | DiffSource::Head => branch_of(None),
        // Staged is the branch too, but a patch that does not match the files
        // on disk — without the chip it is indistinguishable from the above.
        DiffSource::Staged => branch_of(Some(t(L10nKey::ScmChipStaged))),
        DiffSource::Commit { rev, label } => SourceSubject {
            icon: "icons/git-commit.svg",
            text: short_rev(rev),
            chip: None,
            is_rev: true,
            // An empty subject is no more use than no label at all, and a
            // `Default::default()` that leaked through would render as one.
            label: label.clone().filter(|l| !l.subject.is_empty()),
        },
        DiffSource::Range { base, head } => SourceSubject {
            icon: "icons/git-commit.svg",
            text: format!("{}…{}", short_rev(base), short_rev(head)),
            chip: None,
            is_rev: true,
            label: None,
        },
        // A pull request: `#12` in mono, its title beside it.
        DiffSource::Patch { id, label } => SourceSubject {
            icon: "icons/github.svg",
            text: id
                .rsplit_once('#')
                .map_or(id.clone(), |(_, n)| format!("#{n}")),
            chip: None,
            is_rev: true,
            label: label.clone().filter(|l| !l.subject.is_empty()),
        },
    }
}

/// `Ada · 2h`, the byline under a commit's subject.
///
/// One string rather than two elements: the separator has to disappear along
/// with whichever half is missing, and a `when_some` chain around a middle dot
/// says less than this does.
fn label_byline(label: &CommitLabel, now: i64) -> String {
    let when = (label.at > 0).then(|| relative_time(now, label.at));
    match (label.author.trim(), when) {
        ("", Some(when)) => when,
        (author, Some(when)) => format!("{author} · {when}"),
        (author, None) => author.to_string(),
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Object ids get cut to eight characters; anything else is already a name a
/// person chose, and cutting `origin/main` in half would only hide which it is.
fn short_rev(rev: &str) -> String {
    let is_oid = rev.len() >= 40 && rev.chars().all(|c| c.is_ascii_hexdigit());
    match is_oid {
        true => rev[..8].to_string(),
        false => rev.to_string(),
    }
}

fn focused_file(snap: &DiffSnapshot, overlay: &DiffOverlayState) -> Option<usize> {
    let path = overlay.focus.as_deref()?;
    snap.files.iter().position(|f| f.path == path)
}

/// The focused path, when it is an *untracked* file — one the snapshot lists
/// by name but holds no patch for. A path that is both (staged half tracked,
/// say) prefers the real patch.
fn untracked_focus<'a>(snap: &DiffSnapshot, focus: Option<&'a str>) -> Option<&'a str> {
    let path = focus?;
    if snap.files.iter().any(|f| f.path == path) {
        return None;
    }
    snap.untracked.iter().any(|u| u == path).then_some(path)
}

/// The file the overlay is focused on, for the header's way back to the list.
///
/// An untracked file is focused like any other but has no entry in `files` —
/// its card is synthesized from the file's own bytes — so reading only `files`
/// left the one view with no way out of it: the breadcrumb never drew, and the
/// list was reachable again only by closing the overlay and reopening it.
fn focused_name(overlay: &DiffOverlayState) -> Option<String> {
    let DiffLoad::Ready(snap) = &overlay.load else {
        return None;
    };
    if let Some(idx) = focused_file(snap, overlay) {
        return Some(snap.files[idx].path.clone());
    }
    untracked_focus(snap, overlay.focus.as_deref()).map(str::to_string)
}

fn empty_snapshot(snap: &DiffSnapshot) -> bool {
    snap.files.is_empty() && snap.untracked.is_empty()
}

fn oversized_summary(snap: &DiffSnapshot, stats: &DiffStats) -> String {
    let mut parts = vec![t_plural(L10nKey::DiffChangedFiles, snap.files.len(), &[])];
    let (added, removed) = stats.totals;
    let total_lines = (added + removed) as usize;
    let loaded = stats.retained_lines;
    let budget = stats.budget_exhausted;
    let per_file = stats.per_file_truncated;
    parts.push(match (budget, per_file) {
        (false, false) => t_plural(L10nKey::DiffLines, total_lines, &[]),
        _ => {
            let cap_key = match (budget, per_file) {
                (true, true) => L10nKey::DiffBudgetAndCap,
                (true, false) => L10nKey::DiffBudget,
                _ => L10nKey::DiffPerFileCap,
            };
            t_fmt(
                L10nKey::DiffChangedLines,
                &[
                    ("total", &total_lines.to_string()),
                    ("loaded", &loaded.to_string()),
                    ("cap", t(cap_key)),
                ],
            )
        }
    });
    if stats.untracked_count > 0 {
        parts.push(t_plural(
            L10nKey::DiffUntrackedSummary,
            stats.untracked_count,
            &[],
        ));
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::diff_list::{build_rows, file_expanded};
    use crate::ui::diff_rows::split_hunk;
    use crate::ui::scm::diff::{AUTO_COLLAPSE_LINES, DiffLine, LineKind, MAX_RENDERED_FILES};
    use lyrel_ui_base::i18n::set_locale;

    #[test]
    fn full_window_diff_background_is_opaque_with_or_without_a_preset() {
        let active = lyrel_ui_base::presets::ActiveBackground {
            fill: lyrel_ui_base::presets::Fill::Solid(0x12_34_56),
            opacity: Some(0.2),
            image: None,
        };
        let mut fallback: Hsla = gpui_kit::rgb(0x65_43_21).into();
        fallback.a = 0.3;
        let mut opaque_fallback = fallback;
        opaque_fallback.a = 1.0;

        assert_eq!(
            diff_overlay_background(Some(&active), fallback),
            crate::ui::theme::window_background_opaque(&active),
            "the active preset must keep its fill while discarding workspace translucency"
        );
        assert_eq!(
            diff_overlay_background(None, fallback),
            opaque_fallback.into(),
            "the theme fallback must also block the window material"
        );
    }

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no: old,
            new_no: new,
            text: text.to_string(),
        }
    }

    #[test]
    fn every_file_status_lands_on_a_shared_decoration() {
        use DecoStatus as D;
        for (status, want) in [
            (FileStatus::Added, D::Added),
            (FileStatus::Modified, D::Modified),
            (FileStatus::Deleted, D::Deleted),
            (FileStatus::Renamed, D::Renamed),
            // A copy is a rename that left the original behind: same letter.
            (FileStatus::Copied, D::Renamed),
            // A symlink that became a file is a modification, not a category
            // of its own — the overlay is the only place that ever saw a `T`.
            (FileStatus::TypeChanged, D::Modified),
            (FileStatus::Unmerged, D::Conflict),
        ] {
            assert_eq!(deco_status(status), want, "{status:?}");
        }
        assert_eq!(status_glyph(deco_status(FileStatus::Unmerged)), "U");
        assert_eq!(status_glyph(deco_status(FileStatus::Copied)), "R");
    }

    #[test]
    fn the_change_column_uses_the_typographic_minus() {
        assert_eq!(unified_marker(LineKind::Added), "+");
        assert_eq!(unified_marker(LineKind::Removed), "\u{2212}");
        assert_ne!(
            unified_marker(LineKind::Removed),
            "-",
            "the ASCII hyphen is narrower than `+`, and the column would wobble"
        );
        assert_eq!(
            unified_marker(LineKind::Context),
            "",
            "a context line is neither, and a placeholder glyph would be noise"
        );
    }

    #[test]
    fn the_header_shortens_an_object_id_and_nothing_else() {
        let oid = "3f2a1b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a";
        assert_eq!(short_rev(oid), "3f2a1b9c");
        assert_eq!(short_rev("v26.7.5"), "v26.7.5");
        assert_eq!(
            short_rev("origin/main"),
            "origin/main",
            "half a ref name says less than the whole of it"
        );
        assert_eq!(short_rev("3f2a1b9"), "3f2a1b9", "already short");
    }

    #[test]
    fn each_source_names_itself_in_the_header() {
        let branch = || "main".to_string();
        let plain = source_subject(&DiffSource::Worktree, branch());
        assert_eq!((plain.icon, plain.text.as_str()), (BRANCH_ICON, "main"));
        assert_eq!(plain.chip, None);
        assert!(!plain.is_rev);

        assert_eq!(source_subject(&DiffSource::Head, branch()).chip, None);

        let staged = source_subject(&DiffSource::Staged, branch());
        assert_eq!(staged.icon, BRANCH_ICON, "still a branch, still its name");
        assert_eq!(
            staged.chip,
            Some("STAGED"),
            "without it the staged patch is indistinguishable from the unstaged one"
        );

        let commit = source_subject(
            &DiffSource::commit("3f2a1b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a"),
            branch(),
        );
        assert_eq!(commit.icon, COMMIT_ICON);
        assert_eq!(commit.text, "3f2a1b9c", "the branch is not what is shown");
        assert!(commit.is_rev);

        let range = source_subject(
            &DiffSource::Range {
                base: "main".into(),
                head: "feature".into(),
            },
            branch(),
        );
        assert_eq!(range.icon, COMMIT_ICON);
        assert_eq!(range.text, "main…feature");
    }

    #[test]
    fn a_labelled_commit_says_what_it_was_about() {
        let label = CommitLabel {
            subject: "fix(scm): stop the panel asking twice".into(),
            author: "Ada".into(),
            at: 1_786_255_391,
        };
        let with = source_subject(
            &DiffSource::Commit {
                rev: "3f2a1b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a".into(),
                label: Some(label.clone()),
            },
            "main".to_string(),
        );
        assert_eq!(with.text, "3f2a1b9c", "the sha is still the identifier");
        assert_eq!(
            with.label.as_ref().map(|l| l.subject.as_str()),
            Some(label.subject.as_str())
        );

        // Nothing else grows a subject line, least of all a working-tree
        // patch, whose "subject" would be a branch name repeated.
        assert!(
            source_subject(&DiffSource::Worktree, "main".into())
                .label
                .is_none()
        );
        assert!(
            source_subject(&DiffSource::Head, "main".into())
                .label
                .is_none()
        );
        assert!(
            source_subject(&DiffSource::commit("deadbeef"), "main".into())
                .label
                .is_none(),
            "a commit nobody has read yet has nothing to say"
        );
        // A default-constructed label is indistinguishable from none, and must
        // not paint an empty row where the subject would go.
        let empty = source_subject(
            &DiffSource::Commit {
                rev: "deadbeef".into(),
                label: Some(CommitLabel::default()),
            },
            "main".into(),
        );
        assert!(empty.label.is_none());
    }

    #[test]
    fn the_byline_drops_the_separator_along_with_the_half_it_joined() {
        let now = 1_786_255_391 + 7200;
        let full = CommitLabel {
            subject: "s".into(),
            author: "Ada".into(),
            at: 1_786_255_391,
        };
        assert_eq!(label_byline(&full, now), "Ada · 2h");
        assert_eq!(
            label_byline(
                &CommitLabel {
                    author: String::new(),
                    ..full.clone()
                },
                now
            ),
            "2h",
            "a commit with no author is not `· 2h`"
        );
        assert_eq!(
            label_byline(&CommitLabel { at: 0, ..full }, now),
            "Ada",
            "and a timestamp that would not parse is not `Ada · 56y`"
        );
    }

    const BRANCH_ICON: &str = "icons/git-branch.svg";
    const COMMIT_ICON: &str = "icons/git-commit.svg";

    fn small_file(path: &str, added: u32) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            old_path: None,
            status: FileStatus::Modified,
            added,
            removed: 0,
            binary: false,
            truncated: None,
            hunks: vec![git_diff::Hunk {
                header: "@@ -1,1 +1,1 @@".to_string(),
                lines: (0..added)
                    .map(|i| line(LineKind::Added, None, Some(i + 1), "x"))
                    .collect(),
            }],
        }
    }

    fn context_heavy_file(path: &str) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            old_path: None,
            status: FileStatus::Modified,
            added: 1,
            removed: 0,
            binary: false,
            truncated: None,
            hunks: vec![git_diff::Hunk {
                header: "@@ -1,7 +1,7 @@".to_string(),
                lines: (0..6)
                    .map(|i| line(LineKind::Context, Some(i + 1), Some(i + 1), "ctx"))
                    .chain(std::iter::once(line(LineKind::Added, None, Some(7), "x")))
                    .collect(),
            }],
        }
    }

    fn choices<const N: usize>(pairs: [(&str, bool); N]) -> HashMap<String, bool> {
        pairs.into_iter().map(|(p, v)| (p.to_string(), v)).collect()
    }

    fn banner(snap: &DiffSnapshot) -> String {
        set_locale("en");
        oversized_summary(snap, &snap.stats())
    }

    #[test]
    fn per_file_collapse_is_unchanged_below_the_repo_threshold() {
        let small = small_file("small.rs", 10);
        let big = small_file("big.rs", AUTO_COLLAPSE_LINES + 1);
        let none = HashMap::new();
        assert!(file_expanded(&small, &none, false));
        assert!(!file_expanded(&big, &none, false));

        let picked = choices([("small.rs", false), ("big.rs", true)]);
        assert!(!file_expanded(&small, &picked, false));
        assert!(file_expanded(&big, &picked, false));
    }

    #[test]
    fn repo_wide_collapse_overrides_the_per_file_default() {
        let small = small_file("small.rs", 10);
        let none = HashMap::new();
        assert!(file_expanded(&small, &none, false));
        assert!(!file_expanded(&small, &none, true), "collapsed en masse");

        assert!(
            file_expanded(&small, &choices([("small.rs", true)]), true),
            "the user's own click still opens it"
        );
    }

    #[test]
    fn explicit_choices_survive_an_oversized_transition() {
        let opened = small_file("opened.rs", 10);
        let closed = small_file("closed.rs", 10);
        let untouched = small_file("untouched.rs", 10);
        let picked = choices([("opened.rs", true), ("closed.rs", false)]);

        for collapse_all in [true, false] {
            assert!(
                file_expanded(&opened, &picked, collapse_all),
                "an explicitly opened file stays open (collapse_all={collapse_all})"
            );
            assert!(
                !file_expanded(&closed, &picked, collapse_all),
                "an explicitly closed file stays closed (collapse_all={collapse_all})"
            );
        }
        assert!(!file_expanded(&untouched, &picked, true));
        assert!(file_expanded(&untouched, &picked, false));
    }

    #[test]
    fn many_medium_files_are_oversized_and_build_no_rows() {
        let snap = DiffSnapshot {
            files: (0..60)
                .map(|i| small_file(&format!("f{i}.rs"), 150))
                .collect(),
            ..Default::default()
        };
        assert!(
            snap.files.iter().all(|f| f.added <= AUTO_COLLAPSE_LINES),
            "no single file is over the per-file threshold"
        );
        assert!(snap.stats().oversized);

        let none = HashMap::new();
        let rows_expanded: usize = snap
            .files
            .iter()
            .filter(|f| file_expanded(f, &none, false))
            .flat_map(|f| &f.hunks)
            .map(|h| split_hunk(&h.lines).len())
            .sum();
        let rows_collapsed: usize = snap
            .files
            .iter()
            .filter(|f| file_expanded(f, &none, true))
            .flat_map(|f| &f.hunks)
            .map(|h| split_hunk(&h.lines).len())
            .sum();
        assert_eq!(rows_expanded, 9000, "what the old rule would have built");
        assert_eq!(rows_collapsed, 0);
    }

    #[test]
    fn an_ordinary_busy_tree_is_not_oversized() {
        let snap = DiffSnapshot {
            files: (0..40)
                .map(|i| {
                    let mut f = context_heavy_file(&format!("f{i}.rs"));
                    f.hunks = std::iter::repeat_n(f.hunks[0].clone(), 10).collect();
                    f.added = 10;
                    f
                })
                .collect(),
            ..Default::default()
        };
        let (added, removed) = snap.totals();
        assert!(
            snap.stats().retained_lines > (added + removed) as usize * 4,
            "the context lines dominate, as they do in a real diff"
        );
        assert!(
            !snap.stats().oversized,
            "an ordinary afternoon must not read as a tree too large to render \
             ({} retained lines)",
            snap.stats().retained_lines
        );
        let none = HashMap::new();
        assert!(snap.files.iter().all(|f| file_expanded(f, &none, false)));
    }

    #[test]
    fn an_empty_snapshot_reads_as_clean_only_when_the_probe_worked() {
        let clean = DiffSnapshot {
            branch: "main".into(),
            ..Default::default()
        };
        assert!(empty_snapshot(&clean));
        assert!(!clean.read_failed, "nothing went wrong: this tree is clean");

        let broken = DiffSnapshot {
            branch: "main".into(),
            read_failed: true,
            ..Default::default()
        };
        assert!(
            empty_snapshot(&broken),
            "indistinguishable by shape — which is the point"
        );
        assert!(broken.read_failed, "and distinguishable by this");

        let partial = DiffSnapshot {
            files: vec![small_file("one.rs", 3)],
            read_failed: true,
            ..Default::default()
        };
        assert!(!empty_snapshot(&partial));
    }

    #[test]
    fn a_huge_untracked_list_does_not_collapse_the_diff() {
        let snap = DiffSnapshot {
            files: vec![small_file("one.rs", 3)],
            untracked: (0..git_diff::MAX_UNTRACKED)
                .map(|i| format!("node_modules/p{i}/index.js"))
                .collect(),
            untracked_total: 40_000,
            ..Default::default()
        };
        assert!(snap.stats().retained_lines < git_diff::AUTO_COLLAPSE_TOTAL_LINES);
        assert!(snap.files.len() < git_diff::AUTO_COLLAPSE_TOTAL_FILES);
        assert!(
            !snap.stats().oversized,
            "collapsing the diff would not have removed a single untracked row"
        );

        assert_eq!(
            snap.untracked.len(),
            git_diff::MAX_UNTRACKED,
            "retention is capped at the parser"
        );
        assert_eq!(
            snap.untracked.len().min(MAX_RENDERED_FILES),
            MAX_RENDERED_FILES,
            "and rows at the renderer"
        );
        assert_eq!(
            snap.untracked_count(),
            40_000,
            "while the reported count stays the true total"
        );
    }

    /// `ListState::reset` would drop the scroll position, so opening or
    /// closing one file in a long tree would throw the reader back to the top.
    /// Only the rows that actually changed are spliced.
    #[test]
    fn only_the_rows_that_changed_are_spliced() {
        let snap = DiffSnapshot {
            files: vec![
                small_file("a.rs", 2),
                small_file("b.rs", 2),
                small_file("c.rs", 2),
            ],
            ..Default::default()
        };
        let shut = |path: &str| -> HashMap<String, bool> {
            [(path.to_string(), false)].into_iter().collect()
        };
        let open = build_rows(
            &snap,
            &HashMap::new(),
            None,
            DiffViewMode::Unified,
            false,
            &ContentViews::default(),
        );
        let middle_shut = build_rows(
            &snap,
            &shut("b.rs"),
            None,
            DiffViewMode::Unified,
            false,
            &ContentViews::default(),
        );

        let (replaced, with) = spliced_range(&open, &middle_shut);
        assert_eq!(
            (replaced.start, with),
            (5, 1),
            "the first card and the gap after it are untouched"
        );
        assert_eq!(
            open.len() - replaced.end,
            middle_shut.len() - (replaced.start + with),
            "and so is everything below the file that closed"
        );

        let (replaced, with) = spliced_range(&open, &open);
        assert_eq!(
            (replaced.start, replaced.end, with),
            (open.len(), open.len(), 0)
        );
    }

    #[test]
    fn a_list_that_was_empty_or_becomes_empty_splices_in_one_piece() {
        let snap = DiffSnapshot {
            files: vec![small_file("a.rs", 2)],
            ..Default::default()
        };
        let rows = build_rows(
            &snap,
            &HashMap::new(),
            None,
            DiffViewMode::Unified,
            false,
            &ContentViews::default(),
        );

        let (replaced, with) = spliced_range(&[], &rows);
        assert_eq!((replaced.start, replaced.end, with), (0, 0, rows.len()));

        let (replaced, with) = spliced_range(&rows, &[]);
        assert_eq!((replaced.start, replaced.end, with), (0, rows.len(), 0));
    }

    /// A probe that found nothing new still lands a fresh `Arc` over an equal
    /// snapshot. The rows are rightly kept — and the key has to come away
    /// holding the `Arc` that landed, or every frame from then on proves the
    /// two equal the long way: a walk of every line of the patch, per wheel
    /// event.
    #[test]
    fn an_equal_snapshot_leaves_the_key_pointing_at_the_one_that_landed() {
        let held = Arc::new(DiffSnapshot {
            files: vec![small_file("a.rs", 2)],
            ..Default::default()
        });
        let landed = Arc::new(DiffSnapshot {
            files: vec![small_file("a.rs", 2)],
            ..Default::default()
        });
        assert!(
            !Arc::ptr_eq(&held, &landed),
            "two separate Arcs over equal contents"
        );

        let expanded = HashMap::new();
        let mut key = RowsFrom {
            snap: &held,
            preview: None,
            mode: DiffViewMode::Unified,
            focused: None,
            oversized: false,
            expanded: &expanded,
            content: ContentViews::default(),
        }
        .to_key();
        let landed_from = RowsFrom {
            snap: &landed,
            preview: None,
            mode: DiffViewMode::Unified,
            focused: None,
            oversized: false,
            expanded: &expanded,
            content: ContentViews::default(),
        };

        assert!(
            key.describes(&landed_from),
            "nothing about the rows changed"
        );
        key.retarget(&landed_from);
        assert!(
            Arc::ptr_eq(&key.snap, &landed),
            "so the next frame settles it by pointer rather than by contents"
        );
    }

    #[test]
    fn a_focused_untracked_file_asks_for_a_preview_not_the_list() {
        let snap = DiffSnapshot {
            files: vec![small_file("tracked.rs", 3)],
            untracked: vec!["new.md".to_string()],
            ..Default::default()
        };
        assert_eq!(untracked_focus(&snap, Some("new.md")), Some("new.md"));
        assert_eq!(
            untracked_focus(&snap, Some("tracked.rs")),
            None,
            "a real patch wins over the name list"
        );
        assert_eq!(untracked_focus(&snap, Some("absent.rs")), None);
        assert_eq!(untracked_focus(&snap, None), None);
    }

    #[test]
    fn untracked_rows_are_capped_but_the_count_stays_true() {
        let snap = DiffSnapshot {
            untracked: (0..git_diff::MAX_UNTRACKED)
                .map(|i| format!("p{i}"))
                .collect(),
            untracked_total: 12_345,
            ..Default::default()
        };
        let rendered = snap.untracked.len().min(MAX_RENDERED_FILES);
        assert_eq!(rendered, MAX_RENDERED_FILES);
        assert_eq!(snap.untracked_count(), 12_345, "header count is honest");
        assert_eq!(snap.untracked_count() - rendered, 12_045);
    }

    #[test]
    fn untracked_count_falls_back_to_the_retained_length() {
        let snap = DiffSnapshot {
            untracked: vec!["a".into(), "b".into(), "c".into()],
            ..Default::default()
        };
        assert_eq!(snap.untracked_total, 0);
        assert_eq!(snap.untracked_count(), 3);
    }

    #[test]
    fn file_cards_are_capped() {
        let snap = DiffSnapshot {
            files: (0..MAX_RENDERED_FILES + 25)
                .map(|i| small_file(&format!("f{i}.rs"), 1))
                .collect(),
            ..Default::default()
        };
        let shown = snap.files.len().min(MAX_RENDERED_FILES);
        assert_eq!(shown, MAX_RENDERED_FILES);
        assert_eq!(
            snap.files.len() - shown,
            25,
            "the tail gets one summary line"
        );
    }

    #[test]
    fn the_banner_names_the_budget_when_context_outweighs_the_changes() {
        let files: Vec<FileDiff> = (0..200)
            .map(|i| context_heavy_file(&format!("f{i}.rs")))
            .collect();

        let mut truncated = files.clone();
        truncated.push(FileDiff {
            hunks: vec![],
            truncated: Some(Truncation::Budget),
            ..context_heavy_file("dropped.rs")
        });
        let snap = DiffSnapshot {
            files: truncated,
            ..Default::default()
        };
        let (added, removed) = snap.totals();
        let total = (added + removed) as usize;
        assert!(
            snap.stats().retained_lines > total,
            "the context lines outweigh the changed ones — the shape that slipped through"
        );
        assert!(snap.stats().budget_exhausted);

        let summary = banner(&snap);
        assert!(summary.contains("budget"), "{summary}");
        assert!(
            summary.contains(&format!("{total} changed lines")),
            "the exact `+N −N` from the header, not the retained count: {summary}"
        );

        let whole = DiffSnapshot {
            files,
            ..Default::default()
        };
        assert!(!whole.stats().budget_exhausted);
        assert!(!banner(&whole).contains("budget"));
    }

    #[test]
    fn the_banner_names_the_per_file_cap_when_context_outweighs_the_changes() {
        let files: Vec<FileDiff> = (0..200)
            .map(|i| context_heavy_file(&format!("f{i}.rs")))
            .collect();

        let mut cut = files.clone();
        cut.push(FileDiff {
            truncated: Some(Truncation::PerFile),
            ..context_heavy_file("huge.rs")
        });
        let snap = DiffSnapshot {
            files: cut,
            ..Default::default()
        };
        let (added, removed) = snap.totals();
        let total = (added + removed) as usize;
        assert!(
            snap.stats().retained_lines > total,
            "the shape the comparison reads backwards"
        );
        assert!(
            !snap.stats().budget_exhausted,
            "the budget axis is not what fired"
        );

        let summary = banner(&snap);
        assert!(summary.contains("per-file cap"), "{summary}");
        assert!(
            summary.contains(&format!("{total} changed lines")),
            "the exact `+N −N` from the header, not the retained count: {summary}"
        );

        let whole = DiffSnapshot {
            files: files.clone(),
            ..Default::default()
        };
        assert!(!banner(&whole).contains("per-file"));

        let mut both = files;
        both.push(FileDiff {
            truncated: Some(Truncation::PerFile),
            ..context_heavy_file("huge.rs")
        });
        both.push(FileDiff {
            hunks: vec![],
            truncated: Some(Truncation::Budget),
            ..context_heavy_file("dropped.rs")
        });
        let summary = banner(&DiffSnapshot {
            files: both,
            ..Default::default()
        });
        assert!(summary.contains("budget"), "{summary}");
        assert!(summary.contains("per-file cap"), "{summary}");
    }

    #[test]
    #[ignore = "measurement, not an assertion"]
    fn bench_snapshot_share() {
        use std::time::Instant;

        for (label, files, per_file) in [
            ("unbudgeted (v26.7.5 shape)", 300, 300),
            ("budgeted (this build retains)", 300, 67),
        ] {
            let snap = Arc::new(DiffSnapshot {
                files: (0..files)
                    .map(|i| small_file(&format!("f{i}.rs"), per_file))
                    .collect(),
                ..Default::default()
            });
            let lines: usize = snap.stats().retained_lines;

            let t = Instant::now();
            for _ in 0..10 {
                let _deep = (*snap).clone();
            }
            let deep = t.elapsed() / 10;

            let t = Instant::now();
            for _ in 0..100 {
                let _shared = Arc::clone(&snap);
            }
            let shared = t.elapsed() / 100;
            println!(
                "{label}: {files} files / {lines} lines — deep clone {deep:?} vs \
                 Arc::clone {shared:?}, per holder on the UI thread"
            );
        }
    }

    #[test]
    fn a_supplied_patch_is_named_by_its_number() {
        let source = DiffSource::Patch {
            id: "dlivxpr/lyrel#974".into(),
            label: Some(CommitLabel {
                subject: "feat(tabs): reorder".into(),
                author: "migege".into(),
                at: 0,
            }),
        };
        let subject = source_subject(&source, "move-tab-keybind".into());
        assert_eq!(subject.text, "#974");
        assert!(subject.is_rev);
        assert_eq!(subject.icon, "icons/github.svg");
        assert_eq!(subject.label.unwrap().subject, "feat(tabs): reorder");
        assert!(source.is_supplied());
        assert!(!DiffSource::Head.is_supplied());
        // One pull request is one overlay, however it is labelled.
        assert_eq!(
            source,
            DiffSource::Patch {
                id: "dlivxpr/lyrel#974".into(),
                label: None
            }
        );
    }
}

#[cfg(test)]
mod overlay_gpui_tests {
    use super::*;
    use crate::ui::app::test_window;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_ui_base::host_ops::HostId;

    fn overlay_source_and_load(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
    ) -> (DiffSource, bool) {
        app.update_in(vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .expect("an overlay is open");
            (
                overlay.source.clone(),
                matches!(overlay.load, DiffLoad::Loading),
            )
        })
    }

    /// Opening a staged file while a worktree overlay is up must re-probe. The
    /// filter used to match on `(cwd, host)` alone, so it took the "just move
    /// the focus" branch and left the unstaged patch on screen under the
    /// staged file's name.
    #[gpui_kit::test]
    fn a_second_source_over_one_directory_is_a_second_overlay(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let cwd = std::path::PathBuf::from("/no/such/lyrel/repo");

        app.update_in(&mut vcx, |app, window, cx| {
            app.open_diff_overlay(
                HostId::LOCAL,
                cwd.clone(),
                DiffSource::Worktree,
                Some("a.rs".to_string()),
                window,
                cx,
            );
        });
        assert_eq!(
            overlay_source_and_load(&app, &mut vcx),
            (DiffSource::Worktree, true)
        );

        // Pretend the worktree probe landed, so a reused overlay would show it.
        app.update_in(&mut vcx, |app, _, _| {
            let active = app.tabs.active_index();
            let overlay = app.tabs[active].diff_overlay.as_mut().unwrap();
            overlay.loading = false;
            overlay.load = DiffLoad::Ready(Arc::new(DiffSnapshot {
                source: DiffSource::Worktree,
                branch: "main".into(),
                ..Default::default()
            }));
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.open_diff_overlay(
                HostId::LOCAL,
                cwd.clone(),
                DiffSource::Staged,
                Some("a.rs".to_string()),
                window,
                cx,
            );
        });
        assert_eq!(
            overlay_source_and_load(&app, &mut vcx),
            (DiffSource::Staged, true),
            "the same file from a different source is a different question"
        );
    }

    fn one_file_snapshot(source: DiffSource) -> DiffSnapshot {
        use crate::ui::scm::diff::{DiffLine, Hunk, LineKind};
        DiffSnapshot {
            root: std::path::PathBuf::from("/no/such/lyrel/repo"),
            source,
            branch: "main".into(),
            files: vec![FileDiff {
                path: "a.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                added: 1,
                removed: 1,
                binary: false,
                truncated: None,
                hunks: vec![Hunk {
                    header: "@@ -1,2 +1,2 @@".into(),
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Context,
                            old_no: Some(1),
                            new_no: Some(1),
                            text: "keep".into(),
                        },
                        DiffLine {
                            kind: LineKind::Removed,
                            old_no: Some(2),
                            new_no: None,
                            text: "old".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: Some(2),
                            text: "new".into(),
                        },
                    ],
                }],
            }],
            untracked: vec!["scratch.txt".into()],
            untracked_total: 1,
            read_failed: false,
        }
    }

    fn show(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext, source: DiffSource) {
        let cwd = std::path::PathBuf::from("/no/such/lyrel/repo");
        app.update_in(vcx, |app, window, cx| {
            app.open_diff_overlay(HostId::LOCAL, cwd.clone(), source.clone(), None, window, cx);
            let active = app.tabs.active_index();
            let overlay = app.tabs[active].diff_overlay.as_mut().unwrap();
            overlay.loading = false;
            overlay.load = DiffLoad::Ready(Arc::new(one_file_snapshot(source)));
            // The card is what carries the rows, so open it.
            overlay.expanded.insert("a.rs".to_string(), true);
        });
    }

    #[gpui_kit::test]
    fn document_geometry_diff_header_controls_preserve_the_patch_across_scales(
        cx: &mut TestAppContext,
    ) {
        use lyrel_core::core::config::DocumentLayout;

        let (app, mut vcx, _panes) = test_window::harness_with_tabs(cx, 1);
        let source = DiffSource::Patch {
            id: "geometry190".into(),
            label: None,
        };
        show(&app, &mut vcx, source.clone());
        let snapshot = app.read_with(&vcx, |app, _| {
            let DiffLoad::Ready(snapshot) = &app.tabs[0].diff_overlay.as_ref().unwrap().load else {
                panic!("ready fixture patch");
            };
            snapshot.clone()
        });
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            vcx.simulate_scale_factor_change(scale);
            for width in [1440., 1289., 720., 560., 1600.] {
                vcx.simulate_resize(gpui_kit::size(px(width), px(900.)));
                vcx.run_until_parked();
                vcx.update(|window, cx| window.render_frame(cx));
                let layout = vcx
                    .debug_bounds("document-layout-switch")
                    .expect("Dock / Fill track");
                let view = vcx
                    .debug_bounds("diff-overlay-view")
                    .expect("Split / Unified track");
                assert!((layout.center().y - view.center().y).abs() * scale <= px(1.));
                assert!(view.right() <= layout.left());
                if let Some(column) = vcx.debug_bounds("document-column") {
                    let content = vcx
                        .debug_bounds("document-content")
                        .expect("docked diff content");
                    assert!(
                        (content.size.width - (column.size.width - px(1.))).abs() * scale <= px(1.),
                        "scale={scale}, width={width}: column={column:?}, content={content:?}"
                    );
                }
                // Native windows and restored bounds have a 720pt floor. Keep
                // the sub-minimum fallback scenario without claiming its
                // controls form a supported native surface.
                if width < 720. {
                    assert!(vcx.debug_bounds("document-column").is_none());
                    assert_eq!(
                        app.read_with(&vcx, |app, cx| app.document_layout(cx)),
                        DocumentLayout::Dock
                    );
                    continue;
                }
                for (choice, mode) in [
                    (L10nKey::DiffViewUnified, DiffViewMode::Unified),
                    (L10nKey::DiffViewSplit, DiffViewMode::Split),
                ] {
                    let button = vcx
                        .debug_bounds(t(choice))
                        .expect("existing diff view choice");
                    assert!(
                        button.left() >= px(0.) && button.right() <= px(width),
                        "scale={scale}, width={width}, choice={}: button={button:?}, layout={layout:?}, view={view:?}",
                        t(choice)
                    );
                    vcx.simulate_click(button.center(), gpui_kit::Modifiers::none());
                    vcx.run_until_parked();
                    assert_eq!(vcx.update(|_, cx| cx.global::<Config>().diff_view), mode);
                }
                for (choice, intended) in [
                    (L10nKey::DocumentFill, DocumentLayout::Fill),
                    (L10nKey::DocumentDock, DocumentLayout::Dock),
                ] {
                    let button = vcx
                        .debug_bounds(t(choice))
                        .expect("existing document layout choice");
                    assert!(button.left() >= px(0.) && button.right() <= px(width));
                    vcx.update(|window, _| {
                        let close = window.find("diff-overlay-close").bounds();
                        assert!(close.left() >= px(0.) && close.right() <= px(width));
                    });
                    vcx.simulate_click(button.center(), gpui_kit::Modifiers::none());
                    vcx.run_until_parked();
                    app.read_with(&vcx, |app, cx| {
                        assert_eq!(app.document_layout(cx), intended);
                        let overlay = app.tabs[0].diff_overlay.as_ref().unwrap();
                        assert_eq!(overlay.source, source);
                        assert_eq!(overlay.expanded.get("a.rs"), Some(&true));
                        let DiffLoad::Ready(current) = &overlay.load else {
                            panic!("layout and view choices retain the patch");
                        };
                        assert!(Arc::ptr_eq(current, &snapshot));
                    });
                }
            }
        }
        vcx.simulate_resize(gpui_kit::size(px(720.), px(900.)));
        vcx.update(|window, cx| window.click("diff-overlay-close", cx));
        vcx.run_until_parked();
        assert!(app.read_with(&vcx, |app, _| app.tabs[0].diff_overlay.is_none()));
    }

    /// Returning to the terminal docks the current diff instead of closing or
    /// reloading it. The same button the editor uses must preserve a focused
    /// file and the view mode, and change only this tab's document layout.
    #[gpui_kit::test]
    fn the_filled_diffs_terminal_button_docks_without_losing_the_patch(cx: &mut TestAppContext) {
        use lyrel_core::core::config::DocumentLayout;

        let (app, mut vcx, _panes) = test_window::harness_with_tabs(cx, 2);
        vcx.simulate_resize(gpui_kit::size(px(1200.), px(800.)));
        // A supplied patch has no background git probe that can replace the
        // fixture while the simulated click pumps the executor.
        let source = DiffSource::Patch {
            id: "terminal-return-test".into(),
            label: None,
        };
        show(&app, &mut vcx, source.clone());
        let snapshot = app.update_in(&mut vcx, |app, _, cx| {
            app.set_document_layout(DocumentLayout::Fill, cx);
            app.update_config(cx, |cfg| cfg.diff_view = DiffViewMode::Unified);
            let overlay = app
                .tabs
                .active_mut()
                .expect("active tab exists")
                .diff_overlay
                .as_mut()
                .unwrap();
            overlay.focus = Some("a.rs".into());
            let DiffLoad::Ready(snapshot) = &overlay.load else {
                panic!("the fixture has a ready patch");
            };
            snapshot.clone()
        });
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        let button = vcx
            .debug_bounds("document-back-to-terminal")
            .expect("a filled diff exposes the terminal button");
        vcx.simulate_click(button.center(), gpui_kit::Modifiers::none());

        app.update_in(&mut vcx, |app, _, cx| {
            assert_eq!(app.document_layout(cx), DocumentLayout::Dock);
            assert_eq!(
                app.tabs[1].document_layout(),
                None,
                "other tabs keep their layout"
            );
            assert_eq!(cx.global::<Config>().diff_view, DiffViewMode::Unified);
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            assert_eq!(overlay.source, source);
            assert_eq!(overlay.focus.as_deref(), Some("a.rs"));
            assert_eq!(overlay.expanded.get("a.rs"), Some(&true));
            let DiffLoad::Ready(current) = &overlay.load else {
                panic!("docking keeps the ready patch");
            };
            assert!(
                Arc::ptr_eq(current, &snapshot),
                "docking does not reload the patch"
            );
        });
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(300));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.render_frame(cx);
        });
        assert!(
            vcx.debug_bounds("document-back-to-terminal").is_none(),
            "a docked diff already has the terminal beside it"
        );
    }

    /// Every header branch, every row renderer, once each. A missing icon, an
    /// unset global or a panicking helper shows up here rather than the first
    /// time somebody opens a commit.
    #[gpui_kit::test]
    fn every_source_renders_in_every_view(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);

        for mode in [
            DiffViewMode::Split,
            DiffViewMode::Unified,
            DiffViewMode::Content,
        ] {
            app.update_in(&mut vcx, |app, _, cx| {
                app.update_config(cx, |cfg| cfg.diff_view = mode);
            });
            for source in [
                DiffSource::Worktree,
                DiffSource::Staged,
                DiffSource::Head,
                DiffSource::commit("3f2a1b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a"),
                DiffSource::Commit {
                    rev: "3f2a1b9c8d7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a".into(),
                    label: Some(CommitLabel {
                        subject: "fix(scm): read a commit's own header".into(),
                        author: "Ada".into(),
                        at: 1_786_255_391,
                    }),
                },
                DiffSource::Range {
                    base: "main".into(),
                    head: "feature".into(),
                },
            ] {
                show(&app, &mut vcx, source.clone());
                // A real frame, so layout and paint run too: `title_bar_drag`
                // and the segmented track both want a window that is drawing.
                crate::ui::app::render_probe::arm(10_000);
                app.update_in(&mut vcx, |_, _, cx| cx.notify());
                vcx.background_executor.run_until_parked();
                assert!(
                    crate::ui::app::render_probe::draws() > 0,
                    "nothing was drawn, so nothing was proved: {source:?} in {mode:?}"
                );
                app.update_in(&mut vcx, |app, window, cx| {
                    app.close_diff_overlay(window, cx)
                });
            }
        }
    }

    #[gpui_kit::test]
    fn toggling_the_diff_view_mode_writes_config(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let mode =
            |vcx: &mut VisualTestContext| vcx.update(|_, cx| cx.global::<Config>().diff_view);

        assert_eq!(
            mode(&mut vcx),
            DiffViewMode::Split,
            "side by side is what everyone already sees"
        );

        app.update_in(&mut vcx, |app, _, cx| app.toggle_diff_view_mode(cx));
        assert_eq!(mode(&mut vcx), DiffViewMode::Unified);

        app.update_in(&mut vcx, |app, _, cx| app.toggle_diff_view_mode(cx));
        assert_eq!(
            mode(&mut vcx),
            DiffViewMode::Content,
            "and on to the structure"
        );

        app.update_in(&mut vcx, |app, _, cx| app.toggle_diff_view_mode(cx));
        assert_eq!(mode(&mut vcx), DiffViewMode::Split, "and back again");
    }

    /// Focusing an untracked file has to leave a way back to the list.
    ///
    /// Its card is synthesized from the file's own bytes, so it has no entry in
    /// `files` — and the header's breadcrumb read only `files`. The one view
    /// that could be entered was the one view that could not be left except by
    /// closing the overlay and opening it again.
    #[gpui_kit::test]
    fn a_focused_untracked_file_still_has_a_way_back(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let cwd = std::path::PathBuf::from("/no/such/lyrel/repo");

        app.update_in(&mut vcx, |app, window, cx| {
            app.open_diff_overlay(
                HostId::LOCAL,
                cwd.clone(),
                DiffSource::Worktree,
                Some("scratch.txt".to_string()),
                window,
                cx,
            );
            let active = app.tabs.active_index();
            let overlay = app.tabs[active].diff_overlay.as_mut().unwrap();
            overlay.loading = false;
            overlay.load = DiffLoad::Ready(Arc::new(DiffSnapshot {
                source: DiffSource::Worktree,
                branch: "main".into(),
                untracked: vec!["scratch.txt".to_string()],
                untracked_total: 1,
                ..Default::default()
            }));
        });

        app.update_in(&mut vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            assert_eq!(
                focused_name(overlay).as_deref(),
                Some("scratch.txt"),
                "the breadcrumb is the way back"
            );
        });
    }

    /// The same source and the same focus still toggles the overlay shut.
    #[gpui_kit::test]
    fn the_same_source_twice_still_closes(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let cwd = std::path::PathBuf::from("/no/such/lyrel/repo");

        for _ in 0..2 {
            app.update_in(&mut vcx, |app, window, cx| {
                app.open_diff_overlay(
                    HostId::LOCAL,
                    cwd.clone(),
                    DiffSource::Worktree,
                    None,
                    window,
                    cx,
                );
            });
        }
        app.update_in(&mut vcx, |app, _, _| {
            assert!(app.tabs[app.tabs.active_index()].diff_overlay.is_none());
        });
    }
}

/// An overlay that has read its patch has to stop reading it.
///
/// `maybe_refresh_diff_overlay` calls a `Head` overlay stale when the cached
/// git status disagrees with the snapshot on screen, and every landed probe
/// wakes that check by touching the status cache. So a disagreement the probe
/// cannot settle is not a stale badge — it is a loop: read the diff, publish
/// it, wake the watchers, find the same disagreement, read it again. Two `git`
/// processes a lap, `refreshing…` pinned to the header, and a window that
/// costs 7% of a core sitting still.
///
/// The way in is ordinary: switch branches anywhere outside lyrel — another
/// terminal, an editor, a worktree command — and the cached branch is a branch
/// the repository has left. That is what the stale entry below stands for.
///
/// Unix-only, and not for the harness: on Windows the root this test seeds
/// the cache with is not the root the probe lands with, so `scm_epoch` never
/// agrees with the landing snapshot and the overlay re-probes on every frame
/// — `load` reaches `Ready` and `loading` goes straight back to `true`, which
/// is the exact spin this test exists to catch.
///
/// Not the slash direction — `Path` compares by component, so `C:/x` and
/// `C:\x` are already equal. It is the prefix, and since #796 it is this
/// test's own: the product keys a repository by one spelling now
/// (`Host::canonicalize` drops the `\\?\` extended-length prefix and
/// `core::git::git_path` re-spells what git prints), while the seed below
/// still comes straight from `std::fs::canonicalize` and so carries
/// `\\?\C:\Users\—` — a `VerbatimDisk` prefix where everything it is
/// compared against is now `Disk`. Seeding through
/// `lyrel_core::core::path_spelling` should lift this, as a change that can
/// show it green rather than a drive-by.
#[cfg(all(test, unix))]
mod render_idle_gpui_tests {
    use super::*;
    use crate::ui::app::{render_probe, test_window};
    use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};
    use gpui_kit::TestAppContext;
    use lyrel_ui_base::host_ops::HostId;

    const BUDGET: u64 = 200;

    fn git(root: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .expect("git runs");
        assert!(out.status.success(), "git {args:?} failed");
    }

    /// The whole point of the flattened row list: a patch of any size costs
    /// the rows on screen, not the rows in the patch.
    ///
    /// Before this, the overlay built a card per file and an element per line
    /// on every frame, and gpui notifies the view on every scroll wheel event
    /// — so a few hundred lines of diff rebuilt tens of thousands of elements
    /// tens of times a second, and the window visibly stalled.
    #[gpui_kit::test]
    fn a_long_patch_builds_only_the_rows_on_screen(cx: &mut TestAppContext) {
        const LINES: usize = 800;

        let root = std::env::temp_dir().join(format!("lyrel-diff-rows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        let before: String = (0..LINES).map(|i| format!("line {i}\n")).collect();
        std::fs::write(root.join("long.txt"), &before).unwrap();
        git(&root, &["add", "long.txt"]);
        git(
            &root,
            &[
                "-c",
                "user.email=t@x",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "one",
            ],
        );
        // Every line rewritten, so the patch is a removal and an addition per
        // line rather than a handful of hunks in a sea of context.
        let after: String = (0..LINES).map(|i| format!("edited {i}\n")).collect();
        std::fs::write(root.join("long.txt"), &after).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let open = root.clone();
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_diff_overlay(HostId::LOCAL, open, DiffSource::Head, None, window, cx);
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.background_executor.run_until_parked();
            let ready = app.update_in(&mut vcx, |app, _, _| {
                app.tabs[app.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .is_some_and(|o| matches!(o.load, DiffLoad::Ready(_)) && !o.loading)
            });
            if ready {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the overlay never landed a snapshot"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // 1600 changed lines is well past the auto-collapse threshold, so the
        // card starts shut. Open it: a reader opening a large file is exactly
        // the frame this is about.
        app.update_in(&mut vcx, |app, _, cx| {
            let active = app.tabs.active_index();
            app.tabs[active]
                .diff_overlay
                .as_mut()
                .expect("the overlay is open")
                .expanded
                .insert("long.txt".to_string(), true);
            cx.notify();
        });
        vcx.background_executor.run_until_parked();

        let rows = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .map(|o| o.rows.len())
                .unwrap_or(0)
        });
        assert!(
            rows > LINES,
            "the patch flattens to a row per changed line ({rows} rows)"
        );

        row_probe::take();
        app.update_in(&mut vcx, |_, _, cx| cx.notify());
        vcx.background_executor.run_until_parked();
        let built = row_probe::take();
        assert!(
            built > 0,
            "the list drew something — a probe that counts nothing proves nothing"
        );
        assert!(
            built < rows as u64 / 4,
            "a frame built {built} of {rows} rows: the list is not virtualised"
        );

        // The other half of virtualising: a list counts the rows it has not
        // laid out at zero unless it is given an estimate, and the scrollbar
        // reads that count as the length of the document. Without the size
        // hint the bar reaches 248px into this patch — its thumb fills the
        // track, and dragging it to the bottom lands a screen down.
        let reach = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .expect("the overlay is open")
                .list
                .max_offset_for_scrollbar()
                .y
        });
        assert!(
            reach > DIFF_LINE_H * (rows as f32 * 0.75),
            "the scrollbar reaches {reach} into a patch of {rows} rows"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[gpui_kit::test]
    fn an_overlay_over_a_stale_branch_reaches_render_idle(cx: &mut TestAppContext) {
        let root = std::env::temp_dir().join(format!("lyrel-diff-idle-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        git(&root, &["init", "--quiet"]);
        std::fs::write(root.join("a.rs"), "fn main() {}\n").unwrap();
        git(&root, &["add", "a.rs"]);
        git(
            &root,
            &[
                "-c",
                "user.email=t@x",
                "-c",
                "user.name=t",
                "commit",
                "-qm",
                "one",
            ],
        );
        // Something for the overlay to actually show, so it settles on a
        // snapshot rather than on the empty state.
        std::fs::write(root.join("a.rs"), "fn main() { /* edited */ }\n").unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);

        // The cache as a branch switch outside lyrel leaves it: a branch this
        // repository is no longer on, and counts from before the switch.
        let stale = root.clone();
        app.update_in(&mut vcx, |_, _, cx| {
            cx.default_global::<GitStatusCache>();
            cx.update_global::<GitStatusCache, _>(|cache, _| {
                cache.finish_probe(
                    HostId::LOCAL,
                    &stale,
                    Some(RepoSnapshot {
                        root: stale.clone(),
                        home: stale.clone(),
                        branch: "a-branch-this-repo-has-left".into(),
                        counts: Some((99, 99)),
                    }),
                );
            });
        });

        let open = root.clone();
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_diff_overlay(HostId::LOCAL, open, DiffSource::Head, None, window, cx);
        });

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            vcx.background_executor.run_until_parked();
            let ready = app.update_in(&mut vcx, |app, _, _| {
                app.tabs[app.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .is_some_and(|o| matches!(o.load, DiffLoad::Ready(_)) && !o.loading)
            });
            if ready {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the overlay never landed a snapshot"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        test_window::quiesce(&mut vcx, Some(&root));
        render_probe::arm(BUDGET);
        vcx.background_executor.run_until_parked();
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(3));
        vcx.background_executor.run_until_parked();
        render_probe::arm(BUDGET);
        vcx.executor()
            .advance_clock(std::time::Duration::from_secs(9));
        vcx.background_executor.run_until_parked();

        assert_eq!(
            render_probe::draws(),
            0,
            "a settled overlay must stop re-reading its own diff"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The drag itself, in a window: a press, a move, and what lands on the
/// clipboard. The row geometry is `diff_rows`' business and tested there —
/// what these check is the wiring the list hangs on it.
#[cfg(test)]
mod selection_gpui_tests {
    use super::*;
    use crate::ui::app::test_window;
    use crate::ui::diff_rows::RowId;
    use crate::ui::pane::{Pane, PaneSlot};
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use crate::ui::scm::diff::{DiffLine, LineKind};
    use gpui_kit::{Entity, MouseButton, TestAppContext, VisualTestContext};

    const PATH: &str = "src/a.rs";

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old_no: old,
            new_no: new,
            text: text.to_string(),
        }
    }

    /// `a` kept, `b`/`c` replaced by `B`, `d` kept — four split rows, five
    /// unified ones.
    fn patched_file() -> FileDiff {
        FileDiff {
            path: PATH.to_string(),
            old_path: None,
            status: FileStatus::Modified,
            added: 1,
            removed: 2,
            binary: false,
            truncated: None,
            hunks: vec![git_diff::Hunk {
                header: "@@ -1,4 +1,3 @@".to_string(),
                lines: vec![
                    line(LineKind::Context, Some(1), Some(1), "a"),
                    line(LineKind::Removed, Some(2), None, "b"),
                    line(LineKind::Removed, Some(3), None, "c"),
                    line(LineKind::Added, None, Some(2), "B"),
                    line(LineKind::Context, Some(4), Some(3), "d"),
                ],
            }],
        }
    }

    /// The coordinate the list carries on the row `row` of the only hunk.
    fn at(row: usize) -> RowAt {
        RowAt {
            path: PATH.into(),
            id: RowId { hunk: 0, row },
        }
    }

    /// A window with one tab, showing that patch. Built by hand rather than
    /// through `open_diff_overlay`: that dispatches a probe, and a probe
    /// landing mid-test would drop the selection under it.
    fn window(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext) {
        let (app, mut vcx) = test_window::harness(cx);
        app.update_in(&mut vcx, |app, _, cx| {
            let pending = cx.new(|cx| {
                PendingPane::new(
                    "test-box",
                    PendingSpawn {
                        workspace: None,
                        working_directory: None,
                        restore_pane: None,
                        shell: None,
                        agent: None,
                        agent_session_id: None,
                        agent_launch_argv: None,
                        agent_session_scope: None,
                        agent_title: None,
                        run_on_land: None,
                        owner: None,
                        font_size: 14.0,
                    },
                    cx,
                )
            });
            app.tabs
                .push(crate::ui::tab::Tab::new(Pane::leaf(PaneSlot::Connecting(
                    pending,
                ))));
            app.tabs.select(0);
            app.tabs[0].diff_overlay = Some(DiffOverlayState {
                block: None,
                host_id: lyrel_ui_base::host_ops::HostId::LOCAL,
                cwd: PathBuf::from("/repo"),
                source: DiffSource::Head,
                focus_handle: cx.focus_handle(),
                load: DiffLoad::Ready(Arc::new(DiffSnapshot {
                    files: vec![patched_file()],
                    ..Default::default()
                })),
                loading: false,
                expanded: HashMap::new(),
                focus: None,
                preview: None,
                preview_loading: None,
                selection: None,
                selecting: false,
                content: HashMap::new(),
                content_epoch: 0,
                content_host: None,
                list: gpui_kit::ListState::new(0, gpui_kit::ListAlignment::Top, px(256.))
                    .with_uniform_item_height(DIFF_LINE_H),
                rows: Rc::new(Vec::new()),
                rows_key: None,
                review: CodeReview::default(),
                highlight_cache: Rc::new(std::cell::RefCell::new(
                    crate::ui::diff_highlight::DiffHighlightCache::default(),
                )),
                measurement: None,
                epoch: None,
            });
        });
        (app, vcx)
    }

    fn drag(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        mode: DiffViewMode,
        side: Option<Side>,
        from: usize,
        to: usize,
    ) {
        // The view mode is a window-wide setting, and the overlay drops a
        // selection whose rows the current view never drew — so a drag in the
        // unified view has to happen with the unified view on.
        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.diff_view = mode;
            cx.set_global(cfg);
        });
        app.update_in(vcx, |this, window, cx| {
            this.start_diff_selection(&at(from), mode, side, window, cx);
            this.extend_diff_selection(&at(to), side, Some(MouseButton::Left), cx);
        });
    }

    fn copied(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> Option<String> {
        app.update_in(vcx, |this, _, cx| this.copy_diff_selection(cx));
        vcx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
    }

    fn selection(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> Option<DiffSelection> {
        app.update_in(vcx, |this, _, _| {
            this.tabs[0]
                .diff_overlay
                .as_ref()
                .and_then(|o| o.selection.clone())
        })
    }

    #[gpui_kit::test]
    fn a_drag_down_a_column_copies_that_column(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);

        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 0, 3);
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("a\nB\nd"));

        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::Old), 0, 3);
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("a\nb\nc\nd"));

        drag(&app, &mut vcx, DiffViewMode::Unified, None, 1, 3);
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("b\nc\nB"));
    }

    /// A drag that runs up the list leaves the head above the anchor. The
    /// range is read in drawn order either way, so it copies what the same two
    /// rows copy dragged the other way round.
    #[gpui_kit::test]
    fn a_drag_up_a_column_copies_the_same_rows(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);

        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 3, 0);
        let sel = selection(&app, &mut vcx).expect("the drag this test just made");
        assert!(
            sel.head < sel.anchor,
            "the drag ended above where it started"
        );
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("a\nB\nd"));

        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::Old), 3, 0);
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("a\nb\nc\nd"));

        drag(&app, &mut vcx, DiffViewMode::Unified, None, 3, 1);
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("b\nc\nB"));
    }

    /// The overlay is often drawn beside a live shell that holds the keyboard.
    /// Ctrl+C is the copy key only once the overlay has taken focus — until
    /// then the same keystroke would reach the pane and interrupt whatever is
    /// running in it.
    #[gpui_kit::test]
    fn starting_a_drag_takes_the_keyboard(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 0, 1);
        let focused = app.update_in(&mut vcx, |this, window, _| {
            this.tabs[0]
                .diff_overlay
                .as_ref()
                .expect("the overlay this window was built with")
                .focus_handle
                .is_focused(window)
        });
        assert!(focused);
    }

    /// A move with no button held is a release the overlay never saw — over a
    /// pane, or outside the window. The drag ends there rather than resuming
    /// the next time the pointer crosses a row.
    #[gpui_kit::test]
    fn a_release_the_overlay_missed_ends_the_drag(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 0, 1);

        app.update_in(&mut vcx, |this, _, cx| {
            this.extend_diff_selection(&at(3), Some(Side::New), None, cx);
        });
        assert_eq!(
            copied(&app, &mut vcx).as_deref(),
            Some("a\nB"),
            "the range stops where the pointer was last seen holding the button"
        );
    }

    /// The two views pair the same lines into different rows, so a range drawn
    /// in one of them points at other code in the other. `sync_diff_rows` is
    /// where the rows for a frame are settled, so it is where the range that
    /// no longer names any of them is dropped.
    #[gpui_kit::test]
    fn switching_the_view_drops_the_selection(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 0, 3);

        vcx.update(|_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.diff_view = DiffViewMode::Unified;
            cx.set_global(cfg);
        });
        app.update_in(&mut vcx, |this, _, cx| {
            let _ = this.sync_diff_rows(DiffViewMode::Split, cx);
        });
        assert!(selection(&app, &mut vcx).is_none());
    }

    /// A fresh read re-cuts the hunks. A range that survived one would keep
    /// its coordinates and quietly cover other code.
    #[gpui_kit::test]
    fn a_fresh_snapshot_drops_the_selection(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        drag(&app, &mut vcx, DiffViewMode::Split, Some(Side::New), 0, 3);

        app.update_in(&mut vcx, |this, _, cx| {
            this.install_diff_snapshot(
                &DiffProbeKey::new(
                    lyrel_ui_base::host_ops::HostId::LOCAL,
                    Path::new("/repo"),
                    &DiffSource::Head,
                ),
                Some(Arc::new(DiffSnapshot {
                    files: vec![patched_file()],
                    ..Default::default()
                })),
                Some(0),
                cx,
            );
            let overlay = this.tabs[0].diff_overlay.as_ref().unwrap();
            assert!(overlay.selection.is_none());
            assert!(!overlay.selecting);
        });
    }

    #[gpui_kit::test]
    fn a_copy_with_nothing_selected_leaves_the_clipboard_alone(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        vcx.update(|_, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("untouched".into()))
        });
        assert_eq!(copied(&app, &mut vcx).as_deref(), Some("untouched"));
    }

    /// Collapsing a file above the selection re-cuts the list, but not the
    /// rows the range names. A selection keyed on list positions would come
    /// away pointing at whatever slid into those slots.
    #[gpui_kit::test]
    fn collapsing_a_file_above_the_range_leaves_it_on_the_same_lines(cx: &mut TestAppContext) {
        let (app, mut vcx) = window(cx);
        app.update_in(&mut vcx, |this, _, _| {
            let overlay = this.tabs[0].diff_overlay.as_mut().unwrap();
            overlay.load = DiffLoad::Ready(Arc::new(DiffSnapshot {
                files: vec![
                    FileDiff {
                        path: "src/above.rs".to_string(),
                        ..patched_file()
                    },
                    patched_file(),
                ],
                ..Default::default()
            }));
        });
        drag(&app, &mut vcx, DiffViewMode::Unified, None, 1, 3);

        app.update_in(&mut vcx, |this, _, cx| {
            let active = this.tabs.active_index();
            {
                let overlay = this.tabs[active].diff_overlay.as_mut().unwrap();
                overlay.expanded.insert("src/above.rs".to_string(), false);
            }
            let _ = this.sync_diff_rows(DiffViewMode::Split, cx);
        });
        assert_eq!(
            copied(&app, &mut vcx).as_deref(),
            Some("b\nc\nB"),
            "the range still names the same three lines of the same file"
        );
    }
}

/// The Content-aware view through the Diff workbench seam: a real repository
/// on the local Host, the production overlay and probe, and the rows it draws.
#[cfg(test)]
mod content_view_tests {
    mod archive_tests;

    use super::*;
    use crate::ui::app::{render_probe, test_window};
    use crate::ui::content_diff::{ContentFailure, ContentState};
    use crate::ui::scm::diff::{DiffLine, Hunk};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_core::host::local::LocalHost;
    use lyrel_core::host::{
        ContentLimits, ContentQuery, ContentResults, Entry, Host, Meta, Output, SearchHit,
        SharedHost,
    };
    use lyrel_ui_base::host_ops::HostId;
    use lyrel_ui_base::host_registry::HostRegistry;
    use std::io;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    mod svg_tests;

    /// A repository whose index holds the "before" file and whose working
    /// tree holds a moved-and-edited "after". No commit is needed: the
    /// unstaged comparison is index → working tree.
    fn repository() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .expect("git runs");
            assert!(out.status.success(), "git {args:?} failed");
        };
        git(&["init", "--quiet"]);
        std::fs::write(
            root.join("a.rs"),
            "fn alpha() {}\n\nfn beta() {\n    println!(\"beta\");\n}\n\nfn gamma() {}\n",
        )
        .unwrap();
        git(&["add", "a.rs"]);
        // beta moved below gamma and its body changed.
        std::fs::write(
            root.join("a.rs"),
            "fn alpha() {}\n\nfn gamma() {}\n\nfn beta() {\n    println!(\"beta v2\");\n}\n",
        )
        .unwrap();
        (temp, root)
    }

    /// Open the production overlay on `root` in the Content view, letting its
    /// own probe read the patch; only the expansion choice is seeded, the way
    /// a reader's click would.
    fn open(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
        focus: Option<&str>,
        expanded: &[&str],
    ) {
        open_source(app, vcx, root, DiffSource::Worktree, focus, expanded);
    }

    /// As [`open`], for any Git source the overlay can show.
    fn open_source(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        root: &Path,
        source: DiffSource,
        focus: Option<&str>,
        expanded: &[&str],
    ) {
        open_source_on(app, vcx, HostId::LOCAL, root, source, focus, expanded);
    }

    /// As [`open_source`], for an overlay whose files live on another Host.
    fn open_source_on(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        host: HostId,
        root: &Path,
        source: DiffSource,
        focus: Option<&str>,
        expanded: &[&str],
    ) {
        let root = root.to_path_buf();
        let focus = focus.map(str::to_string);
        let expanded: Vec<String> = expanded.iter().map(|p| p.to_string()).collect();
        app.update_in(vcx, |app, window, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.diff_view = DiffViewMode::Content;
            cx.set_global(cfg);
            app.open_diff_overlay(host, root.clone(), source, focus, window, cx);
            let active = app.tabs.active_index();
            let overlay = app.tabs[active]
                .diff_overlay
                .as_mut()
                .expect("an overlay is open");
            for path in expanded {
                overlay.expanded.insert(path, true);
            }
        });
    }

    /// Draw one real frame, so `sync_diff_rows` flattens the rows and the
    /// content dispatch runs.
    fn frame(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) {
        render_probe::arm(10_000);
        app.update_in(vcx, |_, _, cx| cx.notify());
        vcx.background_executor.run_until_parked();
    }

    /// Pump until the overlay's own probe has landed and every named file has
    /// a content state matching `ready`. A frame is drawn each lap: the
    /// content reads are dispatched from render.
    fn pump_until(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        mut done: impl FnMut(&LyrelApp) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            vcx.run_until_parked();
            frame(app, vcx);
            if app.update_in(vcx, |app, _, _| done(app)) {
                return;
            }
            assert!(Instant::now() < deadline, "condition did not settle");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn overlay_ready(app: &LyrelApp, path: &str) -> bool {
        let Some(overlay) = app.tabs[app.tabs.active_index()].diff_overlay.as_ref() else {
            return false;
        };
        app.diff_probes.inflight() == 0
            && !overlay.loading
            && matches!(overlay.content.get(path), Some(ContentState::Ready(_)))
    }

    fn rows(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> Rc<Vec<DiffRow>> {
        app.update_in(vcx, |app, _, _| {
            Rc::clone(
                &app.tabs[app.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .expect("an overlay is open")
                    .rows,
            )
        })
    }

    // ---- Exact Git versions through the Diff workbench seam -------------

    fn git_output(root: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .expect("git runs")
    }

    fn git_ok(root: &Path, args: &[&str]) -> String {
        let out = git_output(root, args);
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A repository with deterministic identity and byte handling, so every
    /// fixture below reads the same on Windows and Unix.
    fn empty_repo() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = lyrel_core::core::path_spelling::local_spelling_buf(
            std::fs::canonicalize(temp.path()).unwrap(),
        );
        git_ok(&root, &["init", "--quiet", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Diff Test"),
            ("user.email", "diff@example.test"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
            ("core.safecrlf", "false"),
        ] {
            git_ok(&root, &["config", key, value]);
        }
        (temp, root)
    }

    fn write_file(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, text).unwrap();
    }

    fn commit_all(root: &Path, message: &str) -> String {
        git_ok(root, &["add", "-A"]);
        git_ok(root, &["commit", "--quiet", "-m", message]);
        git_ok(root, &["rev-parse", "HEAD"]).trim().to_string()
    }

    const V1: &str = "fn alpha() {}\n\nfn beta() {\n    println!(\"v1\");\n}\n";
    const V2: &str = "fn alpha() {}\n\nfn beta() {\n    println!(\"v2\");\n}\n";
    const V3: &str = "fn alpha() {}\n\nfn beta() {\n    println!(\"v3\");\n}\n";

    fn content_texts(
        app: &Entity<LyrelApp>,
        vcx: &mut VisualTestContext,
        rows: &[DiffRow],
    ) -> (Vec<String>, Vec<String>) {
        app.update_in(vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let [mut old_text, mut new_text] = [Vec::new(), Vec::new()];
            for row in rows {
                let (old, new, at) = match row {
                    DiffRow::ContentSplit { old, new, at }
                    | DiffRow::ContentUnified { old, new, at, .. } => (*old, *new, at),
                    _ => continue,
                };
                let ContentState::Ready(file) = &overlay.content[at.path.as_ref()] else {
                    panic!("code row has a comparison")
                };
                if let Some(index) = old {
                    old_text.push(file.code.line(Side::Old, index).to_owned());
                }
                if let Some(index) = new {
                    new_text.push(file.code.line(Side::New, index).to_owned());
                }
            }
            (old_text, new_text)
        })
    }

    fn has(texts: &[String], needle: &str) -> bool {
        texts.iter().any(|text| text.contains(needle))
    }

    fn file_head<'a>(rows: &'a [DiffRow], path: &str) -> &'a FileHead {
        rows.iter()
            .find_map(|row| match row {
                DiffRow::FileHeader(head) if head.path == path => Some(head),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no file header for {path}"))
    }

    fn single_side(rows: &[DiffRow], side: Side) {
        let mut lines = 0;
        for row in rows {
            match row {
                DiffRow::ContentSplit { .. } => panic!("single-side files use one column"),
                DiffRow::ContentUnified {
                    old,
                    new,
                    side: actual,
                    single_side,
                    ..
                } => {
                    assert_eq!(*actual, side);
                    assert!(*single_side);
                    assert_eq!(old.is_some(), side == Side::Old);
                    assert_eq!(new.is_some(), side == Side::New);
                    lines += 1;
                }
                _ => {}
            }
        }
        assert!(lines > 0);
    }

    fn content_has(app: &LyrelApp, path: &str, needle: &str) -> bool {
        let Some(overlay) = app.tabs[app.tabs.active_index()].diff_overlay.as_ref() else {
            return false;
        };
        match overlay.content.get(path) {
            Some(ContentState::Ready(file)) => [Side::Old, Side::New]
                .into_iter()
                .any(|side| file.code.text(side).contains(needle)),
            _ => false,
        }
    }

    fn content_epoch(app: &LyrelApp) -> u64 {
        app.tabs[app.tabs.active_index()]
            .diff_overlay
            .as_ref()
            .expect("an overlay is open")
            .content_epoch
    }

    /// Production reads Host bytes off the UI thread. The focused landing
    /// tests call the same function the same way instead of tripping the
    /// Host's UI-thread guard.
    fn read_content(
        host: lyrel_ui_base::host_registry::SharedHost,
        root: PathBuf,
        plan: crate::ui::content_diff::FetchPlan,
    ) -> ContentResult {
        std::thread::spawn(move || {
            fetch_content(&*host, &root, &plan, FileStatus::Modified).expect("the fixture reads")
        })
        .join()
        .expect("the read thread finishes")
    }

    /// A host with another machine's identity whose bytes really come from a
    /// local fixture directory. It is how a remote overlay is exercised
    /// without a real SSH link: the Host seam is the same one the transport
    /// implements, and the id is what separates "this host's bytes" from the
    /// desktop's.
    ///
    /// A mounted fixture presents a path that does not exist on this desk — a
    /// remote checkout — and backs it with a local directory. Everything the
    /// overlay sees is the mounted path, so only a read through this Host can
    /// reach the bytes; local path resolution has nothing to find.
    struct ForeignDiffHost {
        inner: SharedHost,
        id: HostId,
        can_read_versions: bool,
        machine_host: bool,
        mount: Option<(PathBuf, PathBuf)>,
    }

    impl ForeignDiffHost {
        fn mounted(
            id: HostId,
            shown: &Path,
            backing: &Path,
            can_read_versions: bool,
        ) -> SharedHost {
            Arc::new(Self {
                inner: LocalHost::new(),
                id,
                can_read_versions,
                machine_host: true,
                mount: Some((shown.to_path_buf(), backing.to_path_buf())),
            })
        }

        fn mounted_sftp(id: HostId, shown: &Path, backing: &Path) -> SharedHost {
            Arc::new(Self {
                inner: LocalHost::new(),
                id,
                can_read_versions: false,
                machine_host: false,
                mount: Some((shown.to_path_buf(), backing.to_path_buf())),
            })
        }

        /// The real directory behind a mounted path, or the path unchanged.
        fn backing(&self, p: &Path) -> PathBuf {
            let Some((shown, backing)) = &self.mount else {
                return p.to_path_buf();
            };
            let shown = shown.to_string_lossy();
            let path = p.to_string_lossy();
            if path == shown {
                return backing.clone();
            }
            match path
                .strip_prefix(shown.as_ref())
                .and_then(|rest| rest.strip_prefix(['/', '\\']))
            {
                Some(rest) => backing.join(rest),
                None => p.to_path_buf(),
            }
        }

        fn backing_roots(&self, roots: &[PathBuf]) -> Vec<PathBuf> {
            roots.iter().map(|root| self.backing(root)).collect()
        }
    }

    impl Host for ForeignDiffHost {
        fn is_machine_host(&self) -> bool {
            self.machine_host
        }
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            self.inner.separator()
        }
        fn is_absolute(&self, p: &Path) -> bool {
            self.inner.is_absolute(p) || self.mount.as_ref().is_some_and(|(m, _)| p == m)
        }
        fn read_dir(&self, p: &Path, root: Option<&Path>) -> io::Result<Vec<Entry>> {
            let root = root.map(|root| self.backing(root));
            self.inner.read_dir(&self.backing(p), root.as_deref())
        }
        fn stat(&self, p: &Path) -> io::Result<Meta> {
            self.inner.stat(&self.backing(p))
        }
        fn read_file(&self, p: &Path, max: u64) -> io::Result<Vec<u8>> {
            self.inner.read_file(&self.backing(p), max)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(&self.backing(p))
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            max_dirs: usize,
            hidden: bool,
        ) -> io::Result<Vec<SearchHit>> {
            self.inner
                .search(&self.backing_roots(roots), query, limit, max_dirs, hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &ContentQuery,
            limits: &ContentLimits,
        ) -> io::Result<ContentResults> {
            self.inner
                .search_content(&self.backing_roots(roots), query, limits)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> io::Result<Meta> {
            self.inner.write_file(&self.backing(p), bytes)
        }
        fn create_file_new(&self, p: &Path) -> io::Result<()> {
            self.inner.create_file_new(&self.backing(p))
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.create_dir(&self.backing(p), recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.inner.rename(&self.backing(from), &self.backing(to))
        }
        fn remove(&self, p: &Path, recursive: bool) -> io::Result<()> {
            self.inner.remove(&self.backing(p), recursive)
        }
        fn repo_root(&self, p: &Path) -> io::Result<Option<PathBuf>> {
            self.inner.repo_root(&self.backing(p))
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> io::Result<Output> {
            let mut out = self.inner.git(&self.backing(cwd), args)?;
            // The host claims the mounted root as its own checkout, exactly
            // as a far side would report its own path.
            if out.success()
                && args.len() == 2
                && args[0] == "rev-parse"
                && args[1] == "--show-toplevel"
                && let Some((shown, _)) = &self.mount
            {
                out.stdout = format!("{}\n", shown.to_string_lossy()).into_bytes();
            }
            Ok(out)
        }
        fn git_blob(&self, cwd: &Path, spec: &str, max_bytes: u64) -> io::Result<Option<Vec<u8>>> {
            match self.can_read_versions {
                true => self.inner.git_blob(&self.backing(cwd), spec, max_bytes),
                false => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this fixture peer has no version reads",
                )),
            }
        }
        fn shells(&self) -> io::Result<lyrel_core::core::shells::ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, paths: &[PathBuf]) -> io::Result<lyrel_ui_base::host_ops::WatchSub> {
            self.inner.watch(&self.backing_roots(paths))
        }
    }

    /// The path a mounted fixture presents to the overlay. It names nothing on
    /// this desk: only the Host can resolve it.
    fn foreign_root() -> PathBuf {
        PathBuf::from("/lyrel-fixture/content")
    }

    fn foreign_id() -> HostId {
        HostId::from_connection_key("ssh-direct:lyrel@content-fixture:22")
    }

    /// A repository on the foreign Host, staged to v2 and then edited to v3
    /// in the worktree — the shape of a real remote review.
    fn foreign_repo() -> (tempfile::TempDir, PathBuf) {
        let (temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", V3);
        (temp, root)
    }

    #[gpui_kit::test]
    fn a_remote_staged_view_reads_its_own_hosts_index_not_the_local_copy(cx: &mut TestAppContext) {
        let (_remote_temp, remote_backing) = foreign_repo();
        // A competing desktop checkout with the same relative path: if any
        // read fell back to local resolution, its marker would appear instead.
        let (_local_temp, local_root) = empty_repo();
        write_file(&local_root, "a.rs", "fn local_only() {}\n");

        let id = foreign_id();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let host = ForeignDiffHost::mounted(id, &foreign_root(), &remote_backing, true);
        vcx.update(|_, cx| HostRegistry::insert(cx, host));

        open_source_on(
            &app,
            &mut vcx,
            id,
            &foreign_root(),
            DiffSource::Staged,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        frame(&app, &mut vcx);

        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"v1\""), "the staged old side is HEAD");
        assert!(has(&new, "\"v2\""), "the staged new side is the index");
        assert!(
            !has(&new, "\"v3\""),
            "the worktree edit is not part of the staged comparison"
        );
        assert!(
            !has(&old, "local_only") && !has(&new, "local_only"),
            "a competing local path never substitutes for the Host's bytes"
        );
    }

    #[gpui_kit::test]
    fn a_remote_peer_without_version_reads_explains_and_keeps_the_line_view(
        cx: &mut TestAppContext,
    ) {
        let (_temp, backing) = foreign_repo();
        let id = foreign_id();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(900.)));
        vcx.update(|_, cx| {
            HostRegistry::insert(
                cx,
                ForeignDiffHost::mounted(id, &foreign_root(), &backing, false),
            );
        });

        open_source_on(
            &app,
            &mut vcx,
            id,
            &foreign_root(),
            DiffSource::Worktree,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .is_some_and(|o| {
                    matches!(
                        o.content.get("a.rs"),
                        Some(ContentState::Failed(ContentFailure::RemoteUnsupported))
                    )
                })
        });
        frame(&app, &mut vcx);

        let rows = rows(&app, &mut vcx);
        let status_ix = rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    DiffRow::ContentStatus(L10nKey::DiffContentRemoteUnsupported)
                )
            })
            .expect("the missing capability is named");
        vcx.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            assert!(
                window
                    .find(("diff-content-update-remote-server", status_ix))
                    .visible(),
                "outdated managed RemoteHost should render a clickable Update Remote Server button"
            );
        });
        assert!(
            rows.iter()
                .any(|row| matches!(row, DiffRow::Unified { .. })),
            "the ordinary line diff still draws, single-column at this width"
        );
        assert_eq!(
            vcx.update(|_, cx| cx.global::<Config>().diff_view),
            DiffViewMode::Content,
            "a fallback never rewrites the configured mode"
        );
    }

    #[gpui_kit::test]
    fn sftp_host_without_version_reads_explains_managed_remote_requirement_without_update_button(
        cx: &mut TestAppContext,
    ) {
        let (_temp, backing) = foreign_repo();
        let id = HostId::from_connection_key("sftp:pane:526");
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(900.)));
        vcx.update(|_, cx| {
            HostRegistry::insert(
                cx,
                ForeignDiffHost::mounted_sftp(id, &foreign_root(), &backing),
            );
        });

        open_source_on(
            &app,
            &mut vcx,
            id,
            &foreign_root(),
            DiffSource::Worktree,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .is_some_and(|o| {
                    matches!(
                        o.content.get("a.rs"),
                        Some(ContentState::Failed(ContentFailure::RequiresManagedRemote))
                    )
                })
        });
        frame(&app, &mut vcx);

        let rows = rows(&app, &mut vcx);
        let status_ix = rows
            .iter()
            .position(|row| {
                matches!(
                    row,
                    DiffRow::ContentStatus(L10nKey::DiffContentRequiresManagedRemote)
                )
            })
            .expect("SftpHost should explain that a Managed Remote Workspace is required");
        vcx.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            assert!(
                window
                    .try_find(("diff-content-update-remote-server", status_ix))
                    .is_none(),
                "SftpHost must not render an Update Remote Server button"
            );
        });

        // Calling update_remote_server_for_host on an SftpHost inside a local
        // workspace must be a strict no-op and never trigger update_local_server.
        let before = vcx.update(|_, cx| {
            crate::ui::notification_history::history(cx)
                .read(cx)
                .records()
                .len()
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.update_remote_server_for_host(id, window, cx);
        });
        frame(&app, &mut vcx);
        let after = vcx.update(|_, cx| {
            crate::ui::notification_history::history(cx)
                .read(cx)
                .records()
                .len()
        });
        assert_eq!(
            after, before,
            "SftpHost must never fall back to update_local_server or emit local update notifications"
        );
    }

    #[gpui_kit::test]
    fn a_reconnect_drops_content_from_the_previous_connection(cx: &mut TestAppContext) {
        let (_temp, backing) = foreign_repo();
        let id = foreign_id();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let retired = ForeignDiffHost::mounted(id, &foreign_root(), &backing, true);
        vcx.update(|_, cx| HostRegistry::insert(cx, retired));

        open_source_on(
            &app,
            &mut vcx,
            id,
            &foreign_root(),
            DiffSource::Worktree,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        assert!(
            app.update_in(&mut vcx, |app, _, _| content_has(app, "a.rs", "\"v3\"")),
            "the first connection reads the worktree it saw"
        );

        // Reconnect under the same HostId: a new instance, the same path,
        // and a tree that moved on. No snapshot lands, so only the host
        // identity can fence the old bytes.
        write_file(
            &backing,
            "a.rs",
            "fn alpha() {}\n\nfn beta() {\n    println!(\"v4\");\n}\n",
        );
        vcx.update(|_, cx| {
            HostRegistry::insert(
                cx,
                ForeignDiffHost::mounted(id, &foreign_root(), &backing, true),
            );
        });
        pump_until(&app, &mut vcx, |app| content_has(app, "a.rs", "\"v4\""));
        frame(&app, &mut vcx);

        let rows = rows(&app, &mut vcx);
        let (_, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&new, "\"v4\""), "the live connection's bytes draw");
        assert!(
            !has(&new, "\"v3\""),
            "bytes from the retired connection are gone"
        );
    }

    #[gpui_kit::test]
    fn a_late_landing_from_another_host_is_not_rendered(cx: &mut TestAppContext) {
        let (_remote_temp, remote_backing) = foreign_repo();
        let (_local_temp, local_root) = empty_repo();
        write_file(&local_root, "a.rs", "fn local_index() {}\n");
        git_ok(&local_root, &["add", "a.rs"]);
        write_file(&local_root, "a.rs", "fn local_worktree() {}\n");

        let id = foreign_id();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let retired = ForeignDiffHost::mounted(id, &foreign_root(), &remote_backing, true);
        vcx.update(|_, cx| HostRegistry::insert(cx, retired.clone()));

        open_source_on(
            &app,
            &mut vcx,
            id,
            &foreign_root(),
            DiffSource::Worktree,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));

        // The desktop's own copy of the same relative path is read, with the
        // remote key still in flight. A fresh connection then replaces the
        // host, and the retired read lands late.
        let local_host = app
            .update_in(&mut vcx, |_, _, cx| HostRegistry::lookup(cx, HostId::LOCAL))
            .expect("the local host is registered");
        let plan = plan_for(&DiffSource::Worktree, "a.rs", "a.rs").unwrap();
        let local_file = read_content(local_host, local_root.clone(), plan);
        let epoch = app.update_in(&mut vcx, |app, _, _| content_epoch(app));
        let key = ContentFetchKey {
            host: id,
            cwd: foreign_root(),
            source: DiffSource::Worktree,
            path: "a.rs".into(),
            epoch,
        };
        app.update_in(&mut vcx, |app, _, _| {
            assert_eq!(
                app.content_fetches.request(&retired, &key),
                ContentRequest::Spawn
            );
        });
        vcx.update(|_, cx| {
            HostRegistry::insert(
                cx,
                ForeignDiffHost::mounted(id, &foreign_root(), &remote_backing, true),
            );
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.land_content_fetch(key.clone(), retired.clone(), Ok(local_file), cx);
        });
        assert!(
            !app.update_in(&mut vcx, |app, _, _| content_has(app, "a.rs", "local_")),
            "the other Host's bytes never land in this overlay"
        );

        // A frame asks the live connection again, and only its bytes draw.
        pump_until(&app, &mut vcx, |app| content_has(app, "a.rs", "\"v3\""));
        frame(&app, &mut vcx);
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(
            !has(&old, "local_") && !has(&new, "local_"),
            "the rejected read left nothing behind"
        );
        assert!(has(&new, "\"v3\""), "the remote worktree still draws");
    }

    #[gpui_kit::test]
    fn a_staged_then_edited_file_shows_the_index_version(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        // Stage v2, then edit the working tree again to v3. The staged review
        // is HEAD -> index; only the unstaged review sees v3.
        write_file(&root, "a.rs", V2);
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", V3);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);

        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Staged,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rendered = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rendered);
        assert!(has(&old, "\"v1\""), "the staged old side is HEAD");
        assert!(has(&new, "\"v2\""), "the staged new side is the index");
        assert!(
            !has(&new, "\"v3\""),
            "the later working-tree edit is not what a commit would contain"
        );

        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Worktree,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"v2\""), "the unstaged old side is the index");
        assert!(has(&new, "\"v3\""), "and its new side is the working tree");
        assert!(
            !has(&old, "\"v1\""),
            "HEAD is not part of the unstaged pair"
        );
    }

    #[gpui_kit::test]
    fn the_combined_comparison_reads_head_and_the_working_tree(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", V3);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Head,
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"v1\""));
        assert!(has(&new, "\"v3\""));
        assert!(
            !has(&new, "\"v2\""),
            "combined is HEAD -> working tree, not a chain through the index"
        );
    }

    #[gpui_kit::test]
    fn an_initial_commit_compares_against_an_empty_side(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        let root_rev = commit_all(&root, "root");

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::commit(root_rev),
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        single_side(&rows, Side::New);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(old.is_empty(), "no original side is read");
        assert!(has(&new, "\"v1\""));
    }

    #[gpui_kit::test]
    fn a_merge_commit_compares_with_its_first_parent(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn shared() {\n    println!(\"base\");\n}\n",
        );
        commit_all(&root, "base");
        git_ok(&root, &["checkout", "--quiet", "-b", "side"]);
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn shared() {\n    println!(\"side\");\n}\n",
        );
        commit_all(&root, "side");
        git_ok(&root, &["checkout", "--quiet", "main"]);
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn shared() {\n    println!(\"main\");\n}\n",
        );
        commit_all(&root, "main");
        let merge = git_output(&root, &["merge", "--no-ff", "-m", "merge side", "side"]);
        assert!(!merge.status.success(), "the two edits conflict");
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn shared() {\n    println!(\"merged\");\n}\n",
        );
        let merge_rev = commit_all(&root, "merge");
        assert_eq!(
            git_ok(&root, &["rev-list", "--parents", "-n", "1", "HEAD"])
                .split_whitespace()
                .count(),
            3,
            "the fixture really is a merge"
        );

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::commit(merge_rev),
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"main\""), "the old side is the first parent");
        assert!(has(&new, "\"merged\""));
        assert!(
            !has(&old, "\"side\"") && !has(&new, "\"side\""),
            "the second parent is not one of the two versions"
        );
    }

    #[gpui_kit::test]
    fn a_three_dot_range_reads_the_merge_base(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn body() {\n    println!(\"base\");\n}\n",
        );
        commit_all(&root, "base");
        git_ok(&root, &["checkout", "--quiet", "-b", "feature"]);
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn body() {\n    println!(\"feature\");\n}\n",
        );
        commit_all(&root, "feature");
        git_ok(&root, &["checkout", "--quiet", "main"]);
        write_file(
            &root,
            "a.rs",
            "fn alpha() {}\n\nfn body() {\n    println!(\"main\");\n}\n",
        );
        commit_all(&root, "main");

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Range {
                base: "main".into(),
                head: "feature".into(),
            },
            Some("a.rs"),
            &["a.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"base\""), "three dots start at the merge base");
        assert!(has(&new, "\"feature\""));
        assert!(
            !has(&old, "\"main\""),
            "the base tip's own work is not the old side"
        );
    }

    #[gpui_kit::test]
    fn a_rename_reads_the_old_and_new_paths(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(
            &root,
            "old/name.rs",
            "fn alpha() {\n    println!(\"one\");\n}\n\nfn beta() {\n    println!(\"two\");\n}\n",
        );
        commit_all(&root, "base");
        // `git mv` does not create the destination directory.
        std::fs::create_dir_all(root.join("new")).unwrap();
        git_ok(&root, &["mv", "old/name.rs", "new/name.rs"]);
        write_file(
            &root,
            "new/name.rs",
            "fn alpha() {\n    println!(\"one\");\n}\n\nfn beta() {\n    println!(\"two v2\");\n}\n",
        );
        git_ok(&root, &["add", "-A"]);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);

        // Staged rename: the index's new path against HEAD's old path.
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Staged,
            Some("new/name.rs"),
            &["new/name.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "new/name.rs"));
        let staged_rows = rows(&app, &mut vcx);
        assert_eq!(
            file_head(&staged_rows, "new/name.rs").shown_path,
            "old/name.rs → new/name.rs"
        );
        let (old, new) = content_texts(&app, &mut vcx, &staged_rows);
        assert!(has(&old, "\"two\""));
        assert!(has(&new, "\"two v2\""));

        // The same rename as a commit reads its own two paths.
        let commit = commit_all(&root, "rename");
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::commit(commit),
            Some("new/name.rs"),
            &["new/name.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "new/name.rs"));
        let rows = rows(&app, &mut vcx);
        assert_eq!(
            file_head(&rows, "new/name.rs").shown_path,
            "old/name.rs → new/name.rs"
        );
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"two\""));
        assert!(has(&new, "\"two v2\""));
    }

    #[gpui_kit::test]
    fn added_and_deleted_files_keep_their_empty_sides(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "kept.rs", "fn kept() {}\n");
        write_file(
            &root,
            "gone.rs",
            "fn gone() {\n    println!(\"gone\");\n}\n",
        );
        commit_all(&root, "base");

        // Deleted in the working tree: the index still holds the old side,
        // and the missing new side is empty rather than a read failure.
        std::fs::remove_file(root.join("gone.rs")).unwrap();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Worktree,
            Some("gone.rs"),
            &["gone.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "gone.rs"));
        let worktree_rows = rows(&app, &mut vcx);
        single_side(&worktree_rows, Side::Old);
        let (old, new) = content_texts(&app, &mut vcx, &worktree_rows);
        assert!(has(&old, "println!(\"gone\")"));
        assert!(new.is_empty(), "a deletion has no new side");

        // The combined comparison reads the same empty working-tree side.
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Head,
            Some("gone.rs"),
            &["gone.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "gone.rs"));
        single_side(&rows(&app, &mut vcx), Side::Old);

        // A staged deletion reads the index's empty side, and the commit's
        // deletion reads its parent's old side.
        git_ok(&root, &["add", "gone.rs"]);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Staged,
            Some("gone.rs"),
            &["gone.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "gone.rs"));
        single_side(&rows(&app, &mut vcx), Side::Old);
        let deletion = commit_all(&root, "delete");
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::commit(deletion),
            Some("gone.rs"),
            &["gone.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "gone.rs"));
        single_side(&rows(&app, &mut vcx), Side::Old);

        // Intent-to-add puts a new file in the worktree patch; the index side
        // is git's empty blob.
        write_file(
            &root,
            "fresh.rs",
            "fn fresh() {\n    println!(\"new\");\n}\n",
        );
        git_ok(&root, &["add", "-N", "fresh.rs"]);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Worktree,
            Some("fresh.rs"),
            &["fresh.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "fresh.rs"));
        let rows = rows(&app, &mut vcx);
        single_side(&rows, Side::New);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(old.is_empty(), "an addition has no old side");
        assert!(has(&new, "println!(\"new\")"));
    }

    #[gpui_kit::test]
    fn picture_unknown_binary_is_lazy_and_reports_one_notice(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        std::fs::write(root.join("blob.rs"), [0u8, 1, 2, 3]).unwrap();
        commit_all(&root, "base");
        std::fs::write(root.join("blob.rs"), [0u8, 9, 8, 7, 6]).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, None, &[]);
        pump_until(&app, &mut vcx, |app| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .is_some_and(|overlay| {
                    !overlay.loading && matches!(overlay.load, DiffLoad::Ready(_))
                })
        });
        frame(&app, &mut vcx);
        let before = rows(&app, &mut vcx);
        let head = file_head(&before, "blob.rs");
        assert!(head.binary && head.expandable && !head.expanded);
        let header = ("diff-file-header", head.index);
        app.update_in(&mut vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            assert!(!overlay.content.contains_key("blob.rs"));
        });
        vcx.update(|window, cx| {
            use gpui_kit::test::TestWindowExt as _;
            window.render_frame(cx);
            window.click(header, cx);
        });
        pump_until(&app, &mut vcx, |app| {
            content_failed(app, "blob.rs", ContentFailure::Binary)
        });
        let rows = rows(&app, &mut vcx);
        assert_eq!(
            rows.iter()
                .filter(|row| matches!(
                    row,
                    DiffRow::ContentStatus(L10nKey::DiffContentUnknownBinary)
                ))
                .count(),
            1
        );
    }

    #[gpui_kit::test]
    fn an_untracked_binary_file_keeps_its_indication(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "kept.rs", "fn kept() {}\n");
        commit_all(&root, "base");
        std::fs::write(root.join("blob.rs"), [0u8, 1, 2, 3]).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Worktree,
            Some("blob.rs"),
            &["blob.rs"],
        );
        pump_until(&app, &mut vcx, |app| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .is_some_and(|overlay| {
                    matches!(
                        overlay.content.get("blob.rs"),
                        Some(ContentState::Failed(ContentFailure::Binary))
                    )
                })
        });
        frame(&app, &mut vcx);
        let rows = rows(&app, &mut vcx);
        assert!(!file_head(&rows, "blob.rs").binary);
        assert!(rows.iter().any(|row| matches!(
            row,
            DiffRow::ContentStatus(L10nKey::DiffContentUnknownBinary)
        )));
    }

    fn content_failed(app: &LyrelApp, path: &str, reason: ContentFailure) -> bool {
        app.tabs[app.tabs.active_index()]
            .diff_overlay
            .as_ref()
            .is_some_and(|overlay| overlay.content.get(path) == Some(&ContentState::Failed(reason)))
    }

    fn has_picture(app: &LyrelApp, path: &str) -> bool {
        app.tabs[app.tabs.active_index()]
            .diff_overlay
            .as_ref()
            .is_some_and(|overlay| {
                matches!(overlay.content.get(path), Some(ContentState::Picture(_)))
            })
    }

    #[gpui_kit::test]
    fn pdf_container_is_lazy_and_reads_past_the_text_limit(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use lyrel_document::pdf::fixtures::comparison_document;

        let (_temp, root) = empty_repo();
        let path = "document.PdF";
        write_file(&root, ".gitattributes", "document.PdF diff\n");
        let write_pdf = |color| {
            let mut pdf = comparison_document(&[color], 96);
            let trailer = b"startxref\n";
            let offset = pdf
                .windows(trailer.len())
                .rposition(|bytes| bytes == trailer)
                .unwrap();
            // Padding after the xref table keeps the file valid without changing its offsets.
            pdf.splice(
                offset..offset,
                std::iter::repeat_n(b' ', crate::ui::content_diff::TEXT_BYTES),
            );
            std::fs::write(root.join(path), pdf).unwrap();
        };
        write_pdf([1, 0, 0]);
        commit_all(&root, "before");
        write_pdf([0, 0, 1]);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, None, &[]);
        pump_until(&app, &mut vcx, |app| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .is_some_and(|overlay| {
                    !overlay.loading && matches!(overlay.load, DiffLoad::Ready(_))
                })
        });
        frame(&app, &mut vcx);
        let collapsed = rows(&app, &mut vcx);
        let head = file_head(&collapsed, path);
        assert!(!head.binary && !head.expanded);
        app.update_in(&mut vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            assert!(!overlay.content.contains_key(path));
        });
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click(("diff-file-header", head.index), cx);
        });
        pump_until(&app, &mut vcx, |app| has_container(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("diff-picture-after").visible());
        });
    }

    #[gpui_kit::test]
    fn font_container_shows_metadata_and_inspects_glyphs_from_grid(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        mod fixture {
            // The shared engine fixture also serves suites needing its
            // compressed-font builders; only truetype is used here.
            #![allow(dead_code)]
            include!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/crates/lyrel-content-diff/tests/fixtures/font.rs"
            ));
        }

        let (_temp, root) = empty_repo();
        let path = "typeface.asset";
        std::fs::write(
            root.join(path),
            fixture::truetype("Before", &[(65, 240, 600), (66, 300, 600)]),
        )
        .unwrap();
        commit_all(&root, "before");
        std::fs::write(
            root.join(path),
            fixture::truetype("After", &[(65, 400, 600), (66, 300, 600), (67, 360, 600)]),
        )
        .unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_container(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let summary = t_fmt(
                L10nKey::DiffContainerFontSummary,
                &[("changed", "2"), ("unchanged", "2"), ("metadata", "3")],
            );
            assert_eq!(
                window.find("diff-container-summary").label(),
                Some(summary.as_str())
            );
            let members = window.within("diff-container-members");
            let name = t_fmt(L10nKey::DiffContainerFontMetadata, &[("table", "name")]);
            assert_eq!(members.find("name").label(), Some(name.as_str()));
            assert_eq!(members.find("name").checked(), Some(true));
            assert!(window.try_find("diff-picture-inspection").is_none());
            window.within("diff-container-members").click("hmtx", cx);
            assert_eq!(
                window
                    .within("diff-container-members")
                    .find("hmtx")
                    .checked(),
                Some(true)
            );

            window.click("diff-container-grid-toggle", cx);
            let grid = window.within("diff-container-grid");
            assert!(grid.find("U+0041").visible());
            assert!(grid.find("U+0043").visible());
            assert!(grid.try_find("U+0042").is_none());
            assert!(grid.try_find("name").is_none());
            window.within("diff-container-grid").click("U+0041", cx);
            assert!(window.find("diff-picture-before").visible());
            assert!(window.find("diff-picture-after").visible());
            for (button, outcome) in [
                ("diff-picture-difference", "diff-picture-heatmap"),
                ("diff-picture-changed-areas", "diff-picture-region-position"),
                ("diff-picture-blend", "diff-picture-blend-canvas"),
                ("diff-picture-swipe", "diff-picture-swipe-canvas"),
                ("diff-picture-side-by-side", "diff-picture-after"),
            ] {
                window.click(button, cx);
                assert!(window.find(outcome).visible());
            }
        });
    }

    #[gpui_kit::test]
    fn pdf_container_opens_changed_pages_from_list_and_grid(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use lyrel_document::pdf::fixtures::comparison_document;

        let (_temp, root) = empty_repo();
        let path = "document.data";
        let red = [1, 0, 0];
        std::fs::write(root.join(path), comparison_document(&[red; 3], 96)).unwrap();
        commit_all(&root, "before");
        std::fs::write(
            root.join(path),
            comparison_document(&[red, [0, 0, 1], [0, 1, 0]], 96),
        )
        .unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_container(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            let summary = t_fmt(
                L10nKey::DiffContainerPdfSummary,
                &[("changed", "2"), ("unchanged", "1")],
            );
            assert_eq!(
                window.find("diff-container-summary").label(),
                Some(summary.as_str())
            );
            let members = window.within("diff-container-members");
            assert!(members.try_find("1").is_none());
            assert_eq!(members.find("2").checked(), Some(true));
            assert!(window.find("diff-picture-before").visible());
            assert!(window.find("diff-picture-after").visible());

            window.click("diff-container-grid-toggle", cx);
            assert!(window.try_find("diff-container-detail").is_none());
            let grid = window.within("diff-container-grid");
            assert!(grid.find("2").visible());
            assert!(grid.find("3").visible());
            assert!(grid.try_find("1").is_none());
            window.within("diff-container-grid").click("3", cx);
            assert!(window.try_find("diff-container-grid").is_none());
            assert_eq!(
                window.within("diff-container-members").find("3").checked(),
                Some(true)
            );
            window.click("diff-picture-difference", cx);
            assert!(window.find("diff-picture-heatmap").visible());
            window.click("diff-picture-changed-areas", cx);
            assert!(window.find("diff-picture-region-position").visible());
            window.click("diff-picture-blend", cx);
            assert!(window.find("diff-picture-blend-canvas").visible());
            window.click("diff-picture-swipe", cx);
            assert!(window.find("diff-picture-swipe-canvas").visible());
            window.within("diff-container-members").click("2", cx);
            assert_eq!(
                window.within("diff-container-members").find("2").checked(),
                Some(true)
            );
            assert!(window.find("diff-picture-after").visible());
        });
    }

    #[gpui_kit::test]
    fn pdf_container_reports_unreadable_versions(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        use lyrel_content_diff::non_text::ContentNotice;
        use lyrel_document::pdf::fixtures::{comparison_document, encrypted_reading_document};

        let (_temp, root) = empty_repo();
        let path = "document.pdf";
        std::fs::write(root.join(path), comparison_document(&[[0, 1, 0]], 96)).unwrap();
        commit_all(&root, "before");
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        for (bytes, notice, key) in [
            (
                encrypted_reading_document(),
                ContentNotice::PdfLocked,
                L10nKey::DiffContainerPdfLocked,
            ),
            (
                b"%PDF-1.7\ninvalid\0".to_vec(),
                ContentNotice::PdfInvalid,
                L10nKey::DiffContainerPdfInvalid,
            ),
        ] {
            std::fs::write(root.join(path), bytes).unwrap();
            open(&app, &mut vcx, &root, Some(path), &[]);
            pump_until(&app, &mut vcx, |app| has_container(app, path));
            vcx.update(|window, cx| {
                window.render_frame(cx);
                assert_eq!(
                    window
                        .find(("diff-container-notice", notice as usize))
                        .label(),
                    Some(t(key))
                );
                assert!(window.try_find("diff-container-members").is_none());
            });
            app.update_in(&mut vcx, |app, window, cx| {
                app.close_diff_overlay(window, cx)
            });
        }
    }

    fn has_container(app: &LyrelApp, path: &str) -> bool {
        app.tabs[app.tabs.active_index()]
            .diff_overlay
            .as_ref()
            .is_some_and(|overlay| {
                matches!(overlay.content.get(path), Some(ContentState::Container(_)))
            })
    }

    fn picture_bytes(color: [u8; 4]) -> Vec<u8> {
        let mut image = image::RgbaImage::from_pixel(12, 10, image::Rgba([30, 40, 80, 255]));
        for y in 3..7 {
            for x in 4..8 {
                image.put_pixel(x, y, image::Rgba(color));
            }
        }
        image.put_pixel(10, 8, image::Rgba(color));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    /// A PNG over the 2 MiB text budget: incompressible noise.
    fn big_picture_bytes(seed: u64) -> Vec<u8> {
        let mut image = image::RgbaImage::new(1024, 1024);
        let mut state = seed | 1;
        for pixel in image.pixels_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *pixel = image::Rgba((state >> 16).to_le_bytes()[..4].try_into().unwrap());
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[gpui_kit::test]
    fn picture_over_the_text_budget_routes_by_magic_despite_a_text_forcing_attribute(
        cx: &mut TestAppContext,
    ) {
        let (_temp, root) = empty_repo();
        write_file(&root, ".gitattributes", "asset.rs diff\n");
        let path = "asset.rs";
        let old = big_picture_bytes(0x5eed);
        assert!(old.len() > crate::ui::content_diff::TEXT_BYTES);
        std::fs::write(root.join(path), &old).unwrap();
        commit_all(&root, "base");
        std::fs::write(root.join(path), big_picture_bytes(0xface)).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        // Git calls the file text, so the first read stops at 2 MiB; the
        // PNG magic must still route it to the 16 MiB non-text comparison.
        pump_until(&app, &mut vcx, |app| has_picture(app, path));
        let limited = app.update_in(&mut vcx, |app, _, _| {
            content_failed(app, path, ContentFailure::TextByteLimit)
        });
        assert!(!limited);
    }

    #[gpui_kit::test]
    fn picture_git_binary_uses_visual_modes_and_the_larger_host_budget(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let (_temp, root) = empty_repo();
        let path = "asset.rs";
        let mut old = picture_bytes([240, 50, 60, 255]);
        let mut new = picture_bytes([20, 210, 20, 255]);
        old.resize(crate::ui::content_diff::TEXT_BYTES + 1, 0);
        new.resize(crate::ui::content_diff::TEXT_BYTES + 1, 0);
        std::fs::write(root.join(path), old).unwrap();
        commit_all(&root, "picture");
        std::fs::write(root.join(path), new).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("diff-picture-before").visible());
            assert!(window.find("diff-picture-after").visible());
            window.click("diff-picture-difference", cx);
            assert!(window.find("diff-picture-heatmap").visible());
            assert!(window.try_find("diff-picture-before").is_none());
            window.click("diff-picture-side-by-side", cx);
            assert!(window.find("diff-picture-before").visible());
            assert!(window.try_find("diff-picture-heatmap").is_none());
            window.click("diff-picture-changed-areas", cx);
            assert!(window.find("diff-picture-crop-before").visible());
            assert!(window.find("diff-picture-crop-after").visible());
            assert_eq!(
                window.find("diff-picture-region-previous").disabled(),
                Some(true)
            );
            let first_region = window
                .find("diff-picture-region-position")
                .label()
                .unwrap()
                .to_owned();
            window.click("diff-picture-region-next", cx);
            assert_ne!(
                window.find("diff-picture-region-position").label(),
                Some(first_region.as_str())
            );
            assert_eq!(
                window.find("diff-picture-region-next").disabled(),
                Some(true)
            );
            window.click("diff-picture-region-previous", cx);
            assert_eq!(
                window.find("diff-picture-region-position").label(),
                Some(first_region.as_str())
            );
        });

        git_ok(&root, &["add", "--", path]);
        let mut over_budget = std::fs::OpenOptions::new()
            .write(true)
            .open(root.join(path))
            .unwrap();
        over_budget
            .set_len((lyrel_content_diff::picture::MAX_PICTURE_BYTES + 1) as u64)
            .unwrap();
        // Change the prefix as well so Git observes an actual worktree change.
        std::io::Write::write_all(&mut over_budget, b"\0").unwrap();
        drop(over_budget);
        open_source(&app, &mut vcx, &root, DiffSource::Head, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| {
            content_failed(app, path, ContentFailure::BinaryByteLimit)
        });
    }

    #[gpui_kit::test]
    fn picture_animation_steps_and_uses_the_shared_modes(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        fn gif(colors: &[[u8; 4]]) -> Vec<u8> {
            use image::codecs::gif::{GifEncoder, Repeat};
            let mut bytes = Vec::new();
            let mut encoder = GifEncoder::new(&mut bytes);
            encoder.set_repeat(Repeat::Infinite).unwrap();
            for color in colors {
                let pixels = image::RgbaImage::from_pixel(32, 18, image::Rgba(*color));
                encoder
                    .encode_frame(image::Frame::from_parts(
                        pixels,
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(50, 1),
                    ))
                    .unwrap();
            }
            drop(encoder);
            bytes
        }

        let (_temp, root) = empty_repo();
        let path = "animation.gif";
        let a = [30, 40, 200, 255];
        let b = [240, 30, 40, 255];
        let c = [240, 240, 30, 255];
        let edit = [30, 240, 40, 255];
        let insert = [200, 30, 200, 255];
        std::fs::write(root.join(path), gif(&[a, b, c])).unwrap();
        commit_all(&root, "animation");
        std::fs::write(root.join(path), gif(&[a, edit, c, insert])).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            window.click("diff-picture-frame-first", cx);
            assert_eq!(
                window.find("diff-picture-frame-next-change").disabled(),
                None
            );
            let unchanged = window
                .find("diff-picture-frame-step")
                .label()
                .unwrap()
                .to_owned();
            window.click("diff-picture-frame-next-change", cx);
            let changed = window
                .find("diff-picture-frame-step")
                .label()
                .unwrap()
                .to_owned();
            assert_ne!(changed, unchanged);
            window.click("diff-picture-difference", cx);
            assert!(window.find("diff-picture-heatmap").visible());
            window.click("diff-picture-blend", cx);
            assert!(window.find("diff-picture-blend-canvas").visible());
            let slider = window.find("diff-picture-blend-slider").bounds();
            let opacity = window
                .find("diff-picture-blend-value")
                .label()
                .unwrap()
                .to_owned();
            window.click_at(
                "diff-picture-blend-slider",
                gpui_kit::point(slider.size.width * 0.8, slider.size.height * 0.5),
                cx,
            );
            assert_ne!(
                window.find("diff-picture-blend-value").label(),
                Some(opacity.as_str())
            );
            window.click("diff-picture-swipe", cx);
            let swipe = window.find("diff-picture-swipe-canvas").bounds();
            let divider = window
                .find("diff-picture-swipe-canvas")
                .label()
                .unwrap()
                .to_owned();
            window.drag(
                swipe.center(),
                swipe.center() + gpui_kit::point(swipe.size.width * 0.2, gpui_kit::px(0.)),
                cx,
            );
            assert_ne!(
                window.find("diff-picture-swipe-canvas").label(),
                Some(divider.as_str())
            );
            let dragged = window
                .find("diff-picture-swipe-canvas")
                .label()
                .unwrap()
                .to_owned();
            window.press("home", cx);
            assert_ne!(
                window.find("diff-picture-swipe-canvas").label(),
                Some(dragged.as_str())
            );
            window.click("diff-picture-frame-next-change", cx);
            assert_ne!(
                window.find("diff-picture-frame-step").label(),
                Some(changed.as_str())
            );
            assert!(window.find("diff-picture-swipe-canvas").visible());
            assert_eq!(
                window.find("diff-picture-frame-next-change").disabled(),
                Some(true)
            );
            window.click("diff-picture-side-by-side", cx);
            assert!(window.try_find("diff-picture-before").is_none());
            assert!(window.find("diff-picture-after").visible());
            window.click("diff-picture-frame-previous-change", cx);
            assert_eq!(
                window.find("diff-picture-frame-step").label(),
                Some(changed.as_str())
            );
        });
    }

    #[gpui_kit::test]
    fn picture_untracked_has_one_preview_and_no_mode_switch(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let (_temp, root) = empty_repo();
        write_file(&root, "kept.rs", "fn kept() {}\n");
        commit_all(&root, "base");
        let path = "new.unknown";
        std::fs::write(root.join(path), picture_bytes([240, 50, 60, 255])).unwrap();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, path));
        vcx.update(|window, cx| {
            window.render_frame(cx);
            assert!(window.find("diff-picture-after").visible());
            assert!(window.try_find("diff-picture-before").is_none());
            assert!(window.try_find("diff-picture-difference").is_none());
        });
    }

    #[gpui_kit::test]
    fn picture_magic_and_text_budget_override_git_attributes(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, ".gitattributes", "asset.rs diff\ncode.rs -diff\n");
        std::fs::write(root.join("asset.rs"), picture_bytes([240, 50, 60, 255])).unwrap();
        write_file(&root, "code.rs", "fn old() {}\n");
        commit_all(&root, "base");
        std::fs::write(root.join("asset.rs"), picture_bytes([20, 210, 20, 255])).unwrap();
        write_file(&root, "code.rs", "fn new() {}\n");

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("asset.rs"), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, "asset.rs"));
        // The patch is forced textual, but the accepted PNG signature routes it visually.
        assert!(!file_head(&rows(&app, &mut vcx), "asset.rs").binary);
        open(&app, &mut vcx, &root, Some("code.rs"), &[]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "code.rs"));

        // Git treats code.rs as binary, so the Host can send more than 2 MiB.
        // Unrecognized raster signatures still leave text subject to its own cap.
        let huge_text = "x".repeat(crate::ui::content_diff::TEXT_BYTES + 1);
        write_file(&root, "code.rs", &huge_text);
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Head,
            Some("code.rs"),
            &[],
        );
        pump_until(&app, &mut vcx, |app| {
            content_failed(app, "code.rs", ContentFailure::TextByteLimit)
        });
    }

    #[gpui_kit::test]
    fn content_mode_keeps_git_line_counts(cx: &mut TestAppContext) {
        let (_temp, root) = repository();
        // Git's own count for the move fixture: the whole moved block reads
        // as removal + addition, which is more than the structural matcher's
        // inner edits.
        let numstat = git_ok(&root, &["diff", "--numstat", "--", "a.rs"]);
        let mut fields = numstat.split_whitespace();
        let added: u32 = fields.next().unwrap().parse().unwrap();
        let removed: u32 = fields.next().unwrap().parse().unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let rows = rows(&app, &mut vcx);
        let head = file_head(&rows, "a.rs");
        assert_eq!(
            (head.added, head.removed),
            (added, removed),
            "the header keeps the Git patch's counts"
        );
    }

    #[gpui_kit::test]
    fn sidebar_head_diff_refreshes_both_views_after_a_same_total_edit(cx: &mut TestAppContext) {
        use crate::ui::scm::status_cache::{GitStatusCache, RepoSnapshot};

        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);
        let numstat = git_ok(&root, &["diff", "--numstat", "HEAD"]);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            cx.default_global::<GitStatusCache>().finish_probe(
                HostId::LOCAL,
                &root,
                Some(RepoSnapshot {
                    root: root.clone(),
                    home: root.clone(),
                    branch: "main".into(),
                    counts: Some((1, 1)),
                }),
            );
            let mut cfg = cx.global::<Config>().clone();
            cfg.diff_view = DiffViewMode::Content;
            cx.set_global(cfg);
            app.toggle_diff_overlay(HostId::LOCAL, root.clone(), window, cx);
        });
        pump_until(&app, &mut vcx, |app| content_has(app, "a.rs", "\"v2\""));

        write_file(&root, "a.rs", V3);
        assert_eq!(git_ok(&root, &["diff", "--numstat", "HEAD"]), numstat);
        app.update_in(&mut vcx, |app, _, cx| {
            app.scm_invalidate(HostId::LOCAL, &root, cx);
        });
        pump_until(&app, &mut vcx, |app| content_has(app, "a.rs", "\"v3\""));

        app.update_in(&mut vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let DiffLoad::Ready(snap) = &overlay.load else {
                panic!("the refreshed patch is ready");
            };
            assert_eq!(snap.branch, "main");
            assert_eq!(snap.totals(), (1, 1));
            let added: Vec<_> = snap.files[0]
                .hunks
                .iter()
                .flat_map(|hunk| &hunk.lines)
                .filter(|line| line.kind == LineKind::Added)
                .map(|line| line.text.as_str())
                .collect();
            assert_eq!(added, ["    println!(\"v3\");"]);
        });
        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"v1\""));
        assert!(has(&new, "\"v3\""));
        assert!(!has(&new, "\"v2\""));
    }

    #[gpui_kit::test]
    fn a_repository_change_invalidates_and_reloads_content(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        let before = app.update_in(&mut vcx, |app, _, _| content_epoch(app));

        // The worktree moves under the open comparison. The SCM epoch is the
        // repository-change signal the overlay watches.
        write_file(&root, "a.rs", V3);
        app.update_in(&mut vcx, |app, _, cx| {
            app.scm_invalidate(HostId::LOCAL, &root, cx);
            app.maybe_refresh_diff_overlay(cx);
        });
        pump_until(&app, &mut vcx, |app| content_has(app, "a.rs", "\"v3\""));
        let after = app.update_in(&mut vcx, |app, _, _| content_epoch(app));
        assert_ne!(before, after, "a new snapshot starts a new content epoch");

        let rows = rows(&app, &mut vcx);
        let (old, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&old, "\"v1\""));
        assert!(has(&new, "\"v3\""));
        assert!(!has(&new, "\"v2\""), "the replaced bytes are gone");
    }

    #[gpui_kit::test]
    fn a_landing_from_another_source_or_snapshot_is_not_applied(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));

        let (host, epoch) = app.update_in(&mut vcx, |app, _, cx| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            (
                lyrel_ui_base::host_registry::HostRegistry::lookup(cx, HostId::LOCAL)
                    .expect("the local host is registered"),
                overlay.content_epoch,
            )
        });
        let plan = plan_for(&DiffSource::Worktree, "a.rs", "a.rs").unwrap();
        let read = || read_content(host.clone(), root.clone(), plan.clone());

        // The old source's read lands after the overlay moved on.
        let mut staged_key = ContentFetchKey {
            host: HostId::LOCAL,
            cwd: root.clone(),
            source: DiffSource::Staged,
            path: "a.rs".into(),
            epoch,
        };
        app.update_in(&mut vcx, |app, _, _| {
            let active = app.tabs.active_index();
            let overlay = app.tabs[active].diff_overlay.as_mut().unwrap();
            overlay.content.remove("a.rs");
            assert_eq!(
                app.content_fetches.request(&host, &staged_key),
                ContentRequest::Spawn
            );
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.land_content_fetch(staged_key.clone(), host.clone(), Ok(read()), cx);
        });
        let installed = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap()
                .content
                .contains_key("a.rs")
        });
        assert!(!installed, "a staged read cannot fill a worktree overlay");

        // A refresh's old epoch lands after the new snapshot replaced it.
        staged_key.source = DiffSource::Worktree;
        staged_key.epoch = epoch.wrapping_add(1);
        app.update_in(&mut vcx, |app, _, _| {
            assert_eq!(
                app.content_fetches.request(&host, &staged_key),
                ContentRequest::Spawn
            );
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.land_content_fetch(staged_key.clone(), host.clone(), Ok(read()), cx);
        });
        let installed = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap()
                .content
                .contains_key("a.rs")
        });
        assert!(!installed, "a snapshot's old bytes cannot install over it");

        // The matching key is the one that may land.
        staged_key.epoch = epoch;
        app.update_in(&mut vcx, |app, _, _| {
            assert_eq!(
                app.content_fetches.request(&host, &staged_key),
                ContentRequest::Spawn
            );
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.land_content_fetch(staged_key.clone(), host.clone(), Ok(read()), cx);
        });
        let ready = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap()
                .content
                .get("a.rs")
                .is_some_and(|state| matches!(state, ContentState::Ready(_)))
        });
        assert!(ready, "the current source and epoch still deliver");
    }

    #[gpui_kit::test]
    fn leaving_content_releases_previews_and_fences_late_landings(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", V1);
        std::fs::write(root.join("asset.png"), picture_bytes([240, 50, 60, 255])).unwrap();
        commit_all(&root, "base");
        write_file(&root, "a.rs", V2);
        std::fs::write(root.join("asset.png"), picture_bytes([20, 210, 20, 255])).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, None, &["a.rs", "asset.png"]);
        pump_until(&app, &mut vcx, |app| {
            has_picture(app, "asset.png") && overlay_ready(app, "a.rs")
        });
        let epoch = app.update_in(&mut vcx, |app, _, _| content_epoch(app));

        // Back to the line view: the heavy preview goes, the light code
        // state stays, and the retired generation is fenced.
        app.update_in(&mut vcx, |app, _, cx| {
            app.update_config(cx, |cfg| cfg.diff_view = DiffViewMode::Split);
        });
        frame(&app, &mut vcx);
        app.update_in(&mut vcx, |app, _, _| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            assert!(
                !overlay.content.contains_key("asset.png"),
                "the preview is released outside the Content view"
            );
            assert!(
                matches!(overlay.content.get("a.rs"), Some(ContentState::Ready(_))),
                "the decoded code stays for the line views"
            );
            assert_ne!(overlay.content_epoch, epoch, "the epoch fences landings");
        });

        // A landing from the retired generation cannot reinstall the preview.
        let (host, key) = app.update_in(&mut vcx, |_, _, cx| {
            let host = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, HostId::LOCAL)
                .expect("the local host is registered");
            let key = ContentFetchKey {
                host: HostId::LOCAL,
                cwd: root.clone(),
                source: DiffSource::Worktree,
                path: "asset.png".into(),
                epoch,
            };
            (host, key)
        });
        let plan = plan_for(&DiffSource::Worktree, "asset.png", "asset.png").unwrap();
        let read = read_content(host.clone(), root.clone(), plan);
        app.update_in(&mut vcx, |app, _, cx| {
            assert_eq!(
                app.content_fetches.request(&host, &key),
                ContentRequest::Spawn
            );
            app.land_content_fetch(key, host.clone(), Ok(read), cx);
        });
        let installed = app.update_in(&mut vcx, |app, _, _| {
            app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap()
                .content
                .contains_key("asset.png")
        });
        assert!(
            !installed,
            "a pre-release landing cannot reinstall the preview"
        );
    }

    #[gpui_kit::test]
    fn two_tabs_share_presentations_but_not_inspections(cx: &mut TestAppContext) {
        use crate::ui::diff_picture::VisualComparisonMode;

        let (_temp, root) = empty_repo();
        let path = "asset.png";
        std::fs::write(root.join(path), picture_bytes([240, 50, 60, 255])).unwrap();
        commit_all(&root, "base");
        std::fs::write(root.join(path), picture_bytes([20, 210, 20, 255])).unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 2);
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, path));
        app.update_in(&mut vcx, |app, _, _| app.tabs.select(1));
        open(&app, &mut vcx, &root, Some(path), &[]);
        pump_until(&app, &mut vcx, |app| has_picture(app, path));

        // One landing serves every overlay showing the source. Align the
        // generations, then deliver a single read to both tabs.
        let (host, key) = app.update_in(&mut vcx, |app, _, cx| {
            let host = lyrel_ui_base::host_registry::HostRegistry::lookup(cx, HostId::LOCAL)
                .expect("the local host is registered");
            for tab in app.tabs.iter_mut() {
                let overlay = tab.diff_overlay.as_mut().expect("an overlay is open");
                overlay.content.remove(path);
                overlay.content_epoch = 7;
            }
            let key = ContentFetchKey {
                host: HostId::LOCAL,
                cwd: root.clone(),
                source: DiffSource::Worktree,
                path: path.into(),
                epoch: 7,
            };
            (host, key)
        });
        let plan = plan_for(&DiffSource::Worktree, path, path).unwrap();
        let read = read_content(host.clone(), root.clone(), plan);
        app.update_in(&mut vcx, |app, _, cx| {
            assert_eq!(
                app.content_fetches.request(&host, &key),
                ContentRequest::Spawn
            );
            app.land_content_fetch(key, host.clone(), Ok(read), cx);
        });

        let (first, second) = app.update_in(&mut vcx, |app, _, _| {
            let picture = |tab: usize| match app.tabs[tab]
                .diff_overlay
                .as_ref()
                .and_then(|overlay| overlay.content.get(path))
            {
                Some(ContentState::Picture(picture)) => picture.clone(),
                _ => panic!("tab {tab} holds the picture"),
            };
            (picture(0), picture(1))
        });
        assert_ne!(
            first, second,
            "each tab inspects the picture on its own entity"
        );
        app.update_in(&mut vcx, |_, _, cx| {
            assert_eq!(
                first.read(cx).still_ptr_for_test(),
                second.read(cx).still_ptr_for_test(),
                "the immutable presentation is shared"
            );
            first.update(cx, |inspection, _| {
                inspection.set_mode_for_test(VisualComparisonMode::Difference)
            });
            assert_eq!(
                first.read(cx).mode_for_test(),
                VisualComparisonMode::Difference
            );
            assert_eq!(
                second.read(cx).mode_for_test(),
                VisualComparisonMode::SideBySide,
                "one tab's mode never leaks into the other"
            );
        });
    }

    #[gpui_kit::test]
    fn a_landing_for_the_previous_selection_does_not_replace_the_drawn_file(
        cx: &mut TestAppContext,
    ) {
        let (_temp, root) = empty_repo();
        write_file(&root, "a.rs", "fn alpha() {\n    println!(\"a1\");\n}\n");
        write_file(&root, "b.rs", "fn beta() {\n    println!(\"b1\");\n}\n");
        commit_all(&root, "base");
        write_file(&root, "a.rs", "fn alpha() {\n    println!(\"a2\");\n}\n");
        write_file(&root, "b.rs", "fn beta() {\n    println!(\"b2\");\n}\n");

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));

        // The reader moves to b while a's bytes are already in hand.
        open_source(
            &app,
            &mut vcx,
            &root,
            DiffSource::Worktree,
            Some("b.rs"),
            &["b.rs"],
        );
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "b.rs"));

        let (host, epoch) = app.update_in(&mut vcx, |app, _, cx| {
            (
                lyrel_ui_base::host_registry::HostRegistry::lookup(cx, HostId::LOCAL)
                    .expect("the local host is registered"),
                content_epoch(app),
            )
        });
        let plan = plan_for(&DiffSource::Worktree, "a.rs", "a.rs").unwrap();
        let file = read_content(host.clone(), root.clone(), plan);
        let key = ContentFetchKey {
            host: HostId::LOCAL,
            cwd: root.clone(),
            source: DiffSource::Worktree,
            path: "a.rs".into(),
            epoch,
        };
        app.update_in(&mut vcx, |app, _, _| {
            assert_eq!(
                app.content_fetches.request(&host, &key),
                ContentRequest::Spawn
            );
        });
        app.update_in(&mut vcx, |app, _, cx| {
            app.land_content_fetch(key.clone(), host.clone(), Ok(file), cx);
        });
        frame(&app, &mut vcx);

        let rows = rows(&app, &mut vcx);
        let (_, new) = content_texts(&app, &mut vcx, &rows);
        assert!(has(&new, "\"b2\""), "the selected file is what draws");
        assert!(
            !has(&new, "\"a2\""),
            "a landing for the previous selection cannot replace it"
        );
    }

    #[gpui_kit::test]
    fn moved_rows_keep_their_exact_before_and_after_positions(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        let a = "fn first() { alpha(); }";
        let b = "fn second() { beta(); }";
        let c = "fn third() { gamma(); }";
        write_file(&root, "a.rs", &format!("{a}\n{b}\n{c}\n"));
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", &format!("{b}\n{c}\n{a}\n"));
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
        frame(&app, &mut vcx);
        vcx.update(|_, cx| {
            let app = app.read(cx);
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let context = overlay.highlight_context(cx);
            let mut painted = Vec::new();
            for row in overlay.rows.iter() {
                let DiffRow::ContentSplit { old, new, at } = row else {
                    continue;
                };
                let paint = context.for_content(at).unwrap();
                for (side, line) in [(Side::Old, *old), (Side::New, *new)] {
                    if let Some(line) = line
                        && paint.code.paint(paint.preset, side, line).role == Some(PaintRole::Move)
                    {
                        assert_eq!(paint.code.line(side, line), a);
                        assert!(
                            paint
                                .line_runs(line, side, cx)
                                .iter()
                                .any(|(_, style)| style.background_color
                                    == Some(cx.theme().info.opacity(0.28)))
                        );
                        painted.push((side, line + 1));
                    }
                }
            }
            assert_eq!(painted, [(Side::Old, 1), (Side::New, 3)]);
            assert_eq!(
                file_head(&overlay.rows, "a.rs").magnitude,
                Some(ChangeMagnitude::MoveOnly)
            );
        });
    }

    #[gpui_kit::test]
    fn review_controls_follow_changes_and_move_endpoints(cx: &mut TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;

        let (_temp, root) = empty_repo();
        const PADDING: usize = 64;
        let a = "fn first() { alpha(); }";
        let b = "fn second() { beta(); }";
        let c = "fn third() { gamma(); }";
        let mut middle = String::new();
        for index in 0..PADDING {
            use std::fmt::Write as _;
            writeln!(middle, "fn keep_{index}() {{ same_{index}(); }}").unwrap();
        }
        write_file(&root, "a.rs", &format!("{a}\n{b}\n{middle}{c}\n"));
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", &format!("{b}\n{middle}{c}\n{a}\n"));
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
        frame(&app, &mut vcx);
        let before = "diff-move-a.rs-Old-0";
        let after = "diff-move-a.rs-New-0";
        vcx.update(|window, cx| {
            assert!(window.find(before).visible());
            assert!(window.find(after).visible());
            window.click("diff-fold-a.rs-4", cx);
            assert!(
                window
                    .try_find(after)
                    .is_none_or(|move_control| !move_control.visible())
            );
        });

        let arrival = |vcx: &mut VisualTestContext| {
            app.update_in(vcx, |app, _, _| {
                let overlay = app.tabs[app.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .unwrap();
                let arrival = overlay.review.arrival().expect("a review target is active");
                overlay
                    .rows
                    .iter()
                    .find_map(|row| {
                        let (at, old, new) = match row {
                            DiffRow::ContentSplit { at, old, new }
                            | DiffRow::ContentUnified { at, old, new, .. } => (at, old, new),
                            _ => return None,
                        };
                        [(Side::Old, old), (Side::New, new)]
                            .into_iter()
                            .find_map(|(side, line)| {
                                line.filter(|_| arrival.matches(at, side))
                                    .map(|line| (side, line))
                            })
                    })
                    .unwrap()
            })
        };

        vcx.simulate_keystrokes("n");
        assert_eq!(arrival(&mut vcx), (Side::Old, 0));
        vcx.update(|window, cx| window.click("diff-next-change", cx));
        assert_eq!(arrival(&mut vcx), (Side::New, PADDING + 2));
        vcx.update(|window, _| assert!(window.find(after).visible()));
        vcx.simulate_keystrokes("p");
        assert_eq!(arrival(&mut vcx), (Side::Old, 0));
        vcx.update(|window, cx| window.click("diff-previous-change", cx));
        assert_eq!(arrival(&mut vcx), (Side::New, PADDING + 2));

        vcx.update(|window, cx| window.click(after, cx));
        assert_eq!(arrival(&mut vcx), (Side::Old, 0));
        vcx.update(|window, _| assert!(window.find(before).visible()));
        vcx.simulate_resize(gpui_kit::size(px(1000.), px(900.)));
        frame(&app, &mut vcx);
        assert_eq!(arrival(&mut vcx), (Side::Old, 0));
        vcx.update(|window, cx| window.click(before, cx));
        assert_eq!(arrival(&mut vcx), (Side::New, PADDING + 2));
        vcx.update(|window, cx| window.click(after, cx));
        assert_eq!(arrival(&mut vcx), (Side::Old, 0));
        vcx.update(|window, cx| {
            assert!(window.find(before).visible());
            let app = app.read(cx);
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let at = overlay
                .rows
                .iter()
                .find_map(|row| match row {
                    DiffRow::ContentUnified {
                        old: Some(0), at, ..
                    } => Some(at),
                    _ => None,
                })
                .unwrap();
            let context = overlay.highlight_context(cx);
            let paint = context.for_content(at).unwrap();
            assert!(paint.line_runs(0, Side::Old, cx).iter().any(|(_, style)| {
                style.background_color == Some(cx.theme().info.opacity(0.48))
            }));
        });
    }

    #[gpui_kit::test]
    fn copying_code_through_a_fold_preserves_raw_lines_from_one_column(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        let middle = "\tkeep();\r\n".repeat(12);
        let long = format!("\tlet a = \"{}\";", "abcdef中".repeat(23));
        let old = format!("fn example() {{\r\n{long}\r\n{middle}\tlet b = 2;\r\n}}\r\n");
        let new = old.replace(&long, "\tlet a = 3;").replace("b = 2", "b = 4");
        write_file(&root, "a.rs", &old);
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", &new);
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
        frame(&app, &mut vcx);
        let rows = rows(&app, &mut vcx);
        assert!(
            rows.iter()
                .any(|row| matches!(row, DiffRow::ContentElided { .. }))
        );
        let old_cell = vcx.debug_bounds("diff-code-Old-1").unwrap();
        let new_cell = vcx.debug_bounds("diff-code-New-1").unwrap();
        assert!(old_cell.size.height > DIFF_LINE_H);
        assert_eq!(old_cell.top(), new_cell.top());
        assert_eq!(old_cell.bottom(), new_cell.bottom());
        let start = gpui_kit::point(old_cell.center().x, old_cell.bottom() - px(5.));
        let end = vcx.debug_bounds("diff-code-Old-14").unwrap().center();
        let modifiers = gpui_kit::Modifiers::none();
        vcx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: start,
            modifiers,
            click_count: 1,
            first_mouse: false,
        });
        frame(&app, &mut vcx);
        vcx.simulate_event(MouseMoveEvent {
            position: end,
            pressed_button: Some(MouseButton::Left),
            modifiers,
        });
        vcx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Left,
            position: end,
            modifiers,
            click_count: 1,
        });
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied, Some(format!("{long}\r\n{middle}\tlet b = 2;")));
        let fold = vcx.update(|window, _| {
            use gpui_kit::test::TestWindowExt as _;
            window.find("diff-fold-a.rs-5").bounds().center()
        });
        vcx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: fold,
            modifiers,
            click_count: 1,
            first_mouse: false,
        });
        vcx.simulate_event(gpui_kit::MouseUpEvent {
            button: MouseButton::Left,
            position: fold,
            modifiers,
            click_count: 1,
        });
        frame(&app, &mut vcx);
        assert!(vcx.debug_bounds("diff-code-Old-5").is_some());
        assert_eq!(vcx.debug_bounds("diff-code-Old-1").unwrap(), old_cell);
        vcx.update(|_, cx| {
            cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(String::new()))
        });
        vcx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-c"
        } else {
            "ctrl-c"
        });
        let copied = vcx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied, Some(format!("{long}\r\n{middle}\tlet b = 2;")));

        vcx.simulate_resize(gpui_kit::size(px(1000.), px(900.)));
        frame(&app, &mut vcx);
        assert!(vcx.debug_bounds("diff-code-Old-1").unwrap().size.height > DIFF_LINE_H);
        assert!(vcx.debug_bounds("diff-code-New-5").is_some());
    }

    #[gpui_kit::test]
    fn the_preset_switch_repaints_and_reloads_from_disk(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        let old = "fn f() {\n\tlet a = [1, 2];\n}\n";
        let new = "fn f() {\n\tlet a = [1, 2,];\n}\n";
        write_file(&root, "a.rs", old);
        git_ok(&root, &["add", "a.rs"]);
        write_file(&root, "a.rs", new);
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));
        vcx.simulate_resize(gpui_kit::size(px(1600.), px(900.)));
        frame(&app, &mut vcx);
        let painted = |vcx: &mut VisualTestContext| {
            vcx.update(|_, cx| {
                let app = app.read(cx);
                let overlay = app.tabs[app.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .unwrap();
                let at = overlay
                    .rows
                    .iter()
                    .find_map(|row| match row {
                        DiffRow::ContentSplit {
                            new: Some(1), at, ..
                        } => Some(at),
                        _ => None,
                    })
                    .unwrap();
                let context = overlay.highlight_context(cx);
                let paint = context.for_content(at).unwrap();
                let expanded = expand_tabs(paint.code.line(Side::New, 1));
                paint
                    .line_runs(1, Side::New, cx)
                    .into_iter()
                    .filter_map(|(range, style)| {
                        style
                            .background_color
                            .map(|color| (expanded[range].to_owned(), color))
                    })
                    .collect::<Vec<_>>()
            })
        };
        assert!(painted(&mut vcx).is_empty());
        let _config = Config::lock_config_file();
        for (selector, preset) in [
            ("diff-preset-full", DiffContentPreset::Full),
            ("diff-preset-minimal", DiffContentPreset::Minimal),
        ] {
            let button = vcx
                .debug_bounds(selector)
                .expect("content preset in the header");
            vcx.simulate_click(button.center(), gpui_kit::Modifiers::none());
            frame(&app, &mut vcx);
            assert_eq!(Config::load().diff_content_preset, preset);
            let success = vcx.update(|_, cx| cx.theme().success.opacity(0.28));
            let expected = if preset == DiffContentPreset::Full {
                vec![(",".to_owned(), success)]
            } else {
                Vec::new()
            };
            assert_eq!(painted(&mut vcx), expected);
        }
    }

    #[gpui_kit::test]
    fn collapsed_hunks_show_the_nearest_hidden_declaration_and_file_magnitudes(
        cx: &mut TestAppContext,
    ) {
        let (_temp, root) = empty_repo();
        let old = format!(
            "impl Store {{\n\tfn read(&self) {{\n{}\t\tlet amount = 120;\n\t}}\n}}\n",
            "\t\tkeep();\n".repeat(12)
        );
        let new = old.replace("120", "130");
        let fixtures = [
            ("a.rs", old.as_str(), new.as_str(), ChangeMagnitude::Edited),
            (
                "space.rs",
                "fn f() {\n    run();\n}\n",
                "fn f() {\n        run();\n}\n",
                ChangeMagnitude::WhitespaceOnly,
            ),
            (
                "comment.rs",
                "fn f() {\n    // old\n}\n",
                "fn f() {\n    // new\n}\n",
                ChangeMagnitude::CommentOnly,
            ),
            (
                "format.rs",
                "fn f() { let a = [1, 2]; }\n",
                "fn f() { let a = [1, 2,]; }\n",
                ChangeMagnitude::FormattingOnly,
            ),
            (
                "eol.rs",
                "fn f() {}\r\n",
                "fn f() {}\n",
                ChangeMagnitude::LineEndingOnly,
            ),
        ];
        for (path, old, _, _) in fixtures {
            write_file(&root, path, old);
        }
        git_ok(&root, &["add", "."]);
        for (path, _, new, _) in fixtures {
            write_file(&root, path, new);
        }
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let paths = fixtures.map(|(path, _, _, _)| path);
        open(&app, &mut vcx, &root, None, &paths);
        pump_until(&app, &mut vcx, |app| {
            paths.iter().all(|path| overlay_ready(app, path))
        });
        let rendered = rows(&app, &mut vcx);
        for (path, _, _, magnitude) in fixtures {
            assert_eq!(file_head(&rendered, path).magnitude, Some(magnitude));
        }
        let header = rendered.iter().position(|row| matches!(row, DiffRow::ContentDeclaration(signature) if signature.as_ref() == "fn read(&self)")).expect("nested method signature above its hunk");
        assert!(
            matches!(&rendered[header - 1], DiffRow::ContentElided { path, .. } if path.as_ref() == "a.rs")
        );
        assert!(matches!(
            &rendered[header + 1],
            DiffRow::ContentSplit { .. } | DiffRow::ContentUnified { .. }
        ));
    }

    #[gpui_kit::test]
    fn a_narrow_dock_folds_code_into_one_column(cx: &mut TestAppContext) {
        let (_temp, root) = repository();
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, Some("a.rs"), &["a.rs"]);
        pump_until(&app, &mut vcx, |app| overlay_ready(app, "a.rs"));

        // A 1000pt window seats a docked column of 370pt — under the paired
        // minimum — while a 1600pt one seats 670pt, over it. The decision
        // reads the column, not the window.
        vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1000.), gpui_kit::px(900.)));
        frame(&app, &mut vcx);
        let narrow = rows(&app, &mut vcx);
        assert!(
            narrow
                .iter()
                .any(|row| matches!(row, DiffRow::ContentUnified { .. })),
            "a narrow dock draws the single-column sequence"
        );
        assert!(
            !narrow
                .iter()
                .any(|row| matches!(row, DiffRow::ContentSplit { .. })),
            "and not the paired one"
        );

        vcx.simulate_resize(gpui_kit::size(gpui_kit::px(1600.), gpui_kit::px(900.)));
        frame(&app, &mut vcx);
        let wide = rows(&app, &mut vcx);
        assert!(
            wide.iter()
                .any(|row| matches!(row, DiffRow::ContentSplit { .. })),
            "a wide column pairs the columns again"
        );
    }

    #[gpui_kit::test]
    fn unknown_text_and_bom_git_blobs_get_content_rows(cx: &mut TestAppContext) {
        let (_temp, root) = empty_repo();
        let utf16 = |text: &str| {
            [0xff, 0xfe]
                .into_iter()
                .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
                .collect::<Vec<_>>()
        };
        write_file(&root, "notes.unknown", "keep café old/path\n");
        std::fs::write(
            root.join("script.RS"),
            utf16("fn title() {\r\n    read(19);\r\n}\r\n"),
        )
        .unwrap();
        git_ok(&root, &["add", "--", "notes.unknown", "script.RS"]);
        write_file(&root, "notes.unknown", "keep café new/path\n");
        std::fs::write(
            root.join("script.RS"),
            utf16("fn title() {\r\n    read(42);\r\n}\r\n"),
        )
        .unwrap();

        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        open(&app, &mut vcx, &root, None, &["notes.unknown", "script.RS"]);
        pump_until(&app, &mut vcx, |app| {
            overlay_ready(app, "notes.unknown") && overlay_ready(app, "script.RS")
        });
        frame(&app, &mut vcx);
        let rows = rows(&app, &mut vcx);
        assert!(!file_head(&rows, "script.RS").binary);
        for path in ["notes.unknown", "script.RS"] {
            assert!(rows.iter().any(|row| matches!(row, DiffRow::ContentSplit { at, .. } | DiffRow::ContentUnified { at, .. } if at.path.as_ref() == path)));
        }
        app.update_in(&mut vcx, |app, _, cx| {
            let overlay = app.tabs[app.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let DiffLoad::Ready(snap) = &overlay.load else {
                panic!("ready snapshot")
            };
            assert!(
                snap.files
                    .iter()
                    .any(|file| file.path == "script.RS" && file.binary)
            );
            for (path, line, word) in [("notes.unknown", 0, "new"), ("script.RS", 1, "42")] {
                let Some(ContentState::Ready(content)) = overlay.content.get(path) else {
                    panic!("ready {path}")
                };
                let code = &content.code;
                let text = code.line(Side::New, line);
                let spans = &code
                    .paint(DiffContentPreset::Minimal, Side::New, line)
                    .spans;
                assert_eq!(
                    spans
                        .iter()
                        .map(|span| &text[span.range.start..span.range.end])
                        .collect::<Vec<_>>(),
                    [word]
                );
                if path == "script.RS" {
                    assert!(code.text(Side::New).contains("\r\n"));
                }
            }
            assert_eq!(cx.global::<Config>().diff_view, DiffViewMode::Content);
        });
    }

    #[gpui_kit::test]
    fn a_supplied_patch_explains_missing_blobs_and_paints_changed_words(cx: &mut TestAppContext) {
        let (app, mut vcx, _pane) = test_window::harness_with_tabs(cx, 1);
        let root = PathBuf::from("/no/such/lyrel/repo");
        app.update_in(&mut vcx, |app, window, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.diff_view = DiffViewMode::Content;
            cx.set_global(cfg);
            let snap = DiffSnapshot {
                root: root.clone(),
                source: DiffSource::Patch {
                    id: "owner/repo#1".into(),
                    label: None,
                },
                branch: "main".into(),
                files: vec![FileDiff {
                    path: "a.rs".into(),
                    old_path: None,
                    status: FileStatus::Modified,
                    added: 1,
                    removed: 1,
                    binary: false,
                    truncated: None,
                    hunks: vec![Hunk {
                        header: "@@ -1,2 +1,2 @@".into(),
                        lines: vec![
                            DiffLine {
                                kind: LineKind::Context,
                                old_no: Some(1),
                                new_no: Some(1),
                                text: "keep".into(),
                            },
                            DiffLine {
                                kind: LineKind::Removed,
                                old_no: Some(2),
                                new_no: None,
                                text: "\tkeep café old/path".into(),
                            },
                            DiffLine {
                                kind: LineKind::Added,
                                old_no: None,
                                new_no: Some(2),
                                text: "\tkeep café new/path".into(),
                            },
                        ],
                    }],
                }],
                ..Default::default()
            };
            app.open_supplied_diff(
                HostId::LOCAL,
                Arc::new(snap),
                Some("a.rs".into()),
                window,
                cx,
            );
            let active = app.tabs.active_index();
            let overlay = app.tabs[active].diff_overlay.as_mut().unwrap();
            overlay.expanded.insert("a.rs".to_string(), true);
        });
        frame(&app, &mut vcx);
        let rows = rows(&app, &mut vcx);
        assert!(
            rows.iter()
                .any(|row| matches!(row, DiffRow::ContentStatus(L10nKey::DiffContentPatchOnly))),
            "a patch-only comparison explains itself"
        );
        assert!(rows.iter().any(|row| matches!(row, DiffRow::Split { row, patch_paint: None, .. } if row.left.as_ref().is_some_and(|left| left.text == "keep"))));
        let (row, paint) = rows
            .iter()
            .find_map(|row| match row {
                DiffRow::Split {
                    row,
                    patch_paint: Some(paint),
                    ..
                } => Some((row, paint)),
                _ => None,
            })
            .expect("patch fallback has intraline paint");
        vcx.update(|_, cx| {
            for (cell, paint, word, color) in [
                (
                    row.left.as_ref().unwrap(),
                    &paint[0],
                    "old",
                    cx.theme().danger,
                ),
                (
                    row.right.as_ref().unwrap(),
                    &paint[1],
                    "new",
                    cx.theme().success,
                ),
            ] {
                let runs = patch_line_runs(cell, &[], paint, cx);
                assert_eq!(runs.len(), 1);
                let (range, style) = &runs[0];
                assert_eq!(&cell.text[range.clone()], word);
                assert_eq!(style.background_color, Some(color.opacity(0.28)));
            }
        });
        assert_eq!(
            vcx.update(|_, cx| cx.global::<Config>().diff_view),
            DiffViewMode::Content
        );
    }

    fn content_line_text(file: &ContentFile) -> String {
        format!(
            "{}\n{}",
            file.code.text(Side::Old),
            file.code.text(Side::New)
        )
    }

    /// The real SSH acceptance for #389: an isolated remote Git checkout,
    /// read through the production control link and the same bounded
    /// selected-file retrieval the desktop uses. Staged-then-edited shows the
    /// index version; the worktree comparison shows the edit; a desktop
    /// checkout at the same relative path contributes nothing.
    ///
    /// Deferred fixture: needs an isolated pinned native SSH/SFTP endpoint,
    /// a same-commit `lyrel-server`, and `LYREL_TEST_SSH_LOCAL_SERVER` (see
    /// `.agent/skills/lyrel-development/SKILL.md`), plus `git` on the remote.
    /// Run alone with `--ignored --exact`.
    #[gpui_kit::test]
    #[ignore = "requires isolated pinned native SSH/SFTP, same-commit server, and LYREL_TEST_SSH_LOCAL_SERVER; run alone"]
    fn native_ssh_content_review_reads_the_remote_versions(_: &mut TestAppContext) {
        let binary = PathBuf::from(
            std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("same-commit server"),
        );
        let fixture = crate::native_ssh_graphics_fixture::NativeSshFixture::start(&binary);
        lyrel_core::core::config::set_config_dir(fixture.local_config_dir());
        let host = fixture.connect_control();
        assert!(host.is_connected(), "the isolated SSH link is up");
        let remote_home = PathBuf::from(fixture.remote_home());
        let repo = host.join(&remote_home, "lyrel-389-content");
        host.create_dir(&repo, true).expect("remote fixture repo");

        let git = |args: &[&str]| {
            let out = host.git(&repo, args).expect("remote git runs");
            assert!(
                out.success(),
                "remote git {args:?} failed: {}",
                out.stderr_trimmed()
            );
        };
        git(&["init", "--quiet", "-b", "main"]);
        git(&["config", "user.name", "Content Fixture"]);
        git(&["config", "user.email", "content@fixture.test"]);
        git(&["config", "core.autocrlf", "false"]);
        host.write_file(&host.join(&repo, "a.rs"), V1.as_bytes())
            .expect("remote base file");
        git(&["add", "a.rs"]);
        git(&["commit", "--quiet", "-m", "base"]);
        // Staged v2, then edited to v3. Only the index side may feed the
        // staged comparison.
        host.write_file(&host.join(&repo, "a.rs"), V2.as_bytes())
            .expect("remote staged file");
        git(&["add", "a.rs"]);
        host.write_file(&host.join(&repo, "a.rs"), V3.as_bytes())
            .expect("remote worktree file");

        // A competing desktop checkout at the same relative path.
        let (_local_temp, local_root) = empty_repo();
        write_file(&local_root, "a.rs", "fn local_only() {}\n");
        git_ok(&local_root, &["add", "a.rs"]);

        let staged = plan_for(&DiffSource::Staged, "a.rs", "a.rs").unwrap();
        let worktree = plan_for(&DiffSource::Worktree, "a.rs", "a.rs").unwrap();
        let worker = {
            let host = Arc::clone(&host);
            let repo = repo.clone();
            std::thread::spawn(move || {
                let staged = fetch_content(&*host, &repo, &staged, FileStatus::Modified)
                    .expect("the remote staged pair reads");
                let worktree = fetch_content(&*host, &repo, &worktree, FileStatus::Modified)
                    .expect("the remote worktree pair reads");
                (staged, worktree)
            })
        };
        let (staged, worktree) = worker.join().expect("the read thread finishes");
        let (ContentResult::Code(staged), ContentResult::Code(worktree)) = (staged, worktree)
        else {
            panic!("both Rust comparisons must produce code");
        };

        let staged_text = content_line_text(&staged);
        assert!(
            staged_text.contains("\"v1\""),
            "the staged old side is HEAD"
        );
        assert!(
            staged_text.contains("\"v2\""),
            "the staged new side is the index"
        );
        assert!(
            !staged_text.contains("\"v3\""),
            "the worktree edit is not part of the staged comparison"
        );
        assert!(
            !staged_text.contains("local_only"),
            "the desktop's copy never substitutes for the remote checkout"
        );

        let worktree_text = content_line_text(&worktree);
        assert!(
            worktree_text.contains("\"v2\""),
            "the unstaged old side is the index"
        );
        assert!(
            worktree_text.contains("\"v3\""),
            "the unstaged new side is the worktree"
        );
        assert!(!worktree_text.contains("local_only"));
        assert_ne!(host.id(), HostId::LOCAL);

        // A dropped link is a read failure, never bytes reused from the
        // previous connection.
        let mut fixture = fixture;
        fixture.restart_router();
        let error = host
            .git_blob(&repo, ":a.rs", 1024)
            .expect_err("the retired link cannot answer");
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::NotConnected
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::TimedOut
            ),
            "a dead link must not present a stale version: {error}"
        );
    }
}

#[cfg(test)]
mod highlight_gpui_tests {
    use super::*;
    use crate::ui::app::{render_probe, test_window};
    use crate::ui::diff_highlight::{MAX_HIGHLIGHT_LINE_BYTES, offset_runs_for_prefix};
    use crate::ui::pane::{Pane, PaneSlot};
    use crate::ui::pending_pane::{PendingPane, PendingSpawn};
    use crate::ui::scm::diff::{DiffLine, Hunk};
    use gpui_kit::component::input::HighlightStyleResolver as _;
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};
    use lyrel_ui_base::host_ops::HostId;

    fn harness_with_tab(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext) {
        let (app, mut vcx) = test_window::harness(cx);
        app.update_in(&mut vcx, |app, _, cx| {
            let pending = cx.new(|cx| {
                PendingPane::new(
                    "test-highlight",
                    PendingSpawn {
                        workspace: None,
                        working_directory: None,
                        restore_pane: None,
                        shell: None,
                        agent: None,
                        agent_session_id: None,
                        agent_launch_argv: None,
                        agent_session_scope: None,
                        agent_title: None,
                        run_on_land: None,
                        owner: None,
                        font_size: 14.0,
                    },
                    cx,
                )
            });
            app.tabs
                .push(crate::ui::tab::Tab::new(Pane::leaf(PaneSlot::Connecting(
                    pending,
                ))));
            app.tabs.select(0);
        });
        (app, vcx)
    }

    fn frame(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) {
        render_probe::arm(10_000);
        app.update_in(vcx, |_, _, cx| cx.notify());
        vcx.background_executor.run_until_parked();
    }

    fn sample_rust_snapshot() -> Arc<DiffSnapshot> {
        Arc::new(DiffSnapshot {
            root: PathBuf::from("/virtual-patch"),
            source: DiffSource::Patch {
                id: "syntax-highlight-test".into(),
                label: None,
            },
            branch: "main".into(),
            files: vec![FileDiff {
                path: "src/example.rs".into(),
                old_path: None,
                status: FileStatus::Modified,
                added: 2,
                removed: 1,
                binary: false,
                truncated: None,
                hunks: vec![Hunk {
                    header: "@@ -1,3 +1,4 @@".into(),
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Context,
                            old_no: Some(1),
                            new_no: Some(1),
                            text: "fn compute() -> i32 {".into(),
                        },
                        DiffLine {
                            kind: LineKind::Removed,
                            old_no: Some(2),
                            new_no: None,
                            text: "\tlet old_val = 1;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: Some(2),
                            text: "\tlet new_val = 2;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: Some(3),
                            text: "\tnew_val".into(),
                        },
                        DiffLine {
                            kind: LineKind::Context,
                            old_no: Some(3),
                            new_no: Some(4),
                            text: "}".into(),
                        },
                    ],
                }],
            }],
            ..Default::default()
        })
    }

    #[gpui_kit::test]
    fn standard_diff_split_and_unified_highlight_with_tabs_and_markers(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness_with_tab(cx);
        let snap = sample_rust_snapshot();

        vcx.update(|window, cx| {
            cx.global_mut::<Config>().diff_view = DiffViewMode::Split;
            cx.global_mut::<Config>().editor_diff_syntax_highlight = true;
            app.update(cx, |this, cx| {
                this.open_supplied_diff(
                    HostId::LOCAL,
                    Arc::clone(&snap),
                    Some("src/example.rs".into()),
                    window,
                    cx,
                );
                let active = this.tabs.active_index();
                this.tabs[active]
                    .diff_overlay
                    .as_mut()
                    .unwrap()
                    .expanded
                    .insert("src/example.rs".into(), true);
            });
        });
        frame(&app, &mut vcx);

        // Verify Split mode highlights both old (Unicode `− `) and new (ASCII `+ `) tabbed lines.
        vcx.update(|_, cx| {
            let keyword_color = cx
                .theme()
                .highlight_theme
                .style("keyword")
                .and_then(|s| s.color);
            let app_ref = app.read(cx);
            let overlay = app_ref.tabs[app_ref.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let hctx = overlay.highlight_context(cx);

            let (split_row, at) = overlay
                .rows
                .iter()
                .find_map(|r| match r {
                    DiffRow::Split { row, at, .. }
                        if row.left.as_ref().is_some_and(|c| c.changed)
                            && row.right.as_ref().is_some_and(|c| c.changed) =>
                    {
                        Some((row, at))
                    }
                    _ => None,
                })
                .expect("changed split row");

            let hl = hctx.for_standard(&snap, at);
            let left = split_row.left.as_ref().unwrap();
            let left_runs = hl.split_cell(at.id.hunk, left, Side::Old);
            let left_rendered = format!("− {}", left.text);
            let left_shifted = offset_runs_for_prefix(left_runs, "−".len() + 1, &left_rendered);
            assert!(
                left_shifted
                    .iter()
                    .any(|(r, s)| &left_rendered[r.clone()] == "let" && s.color == keyword_color),
                "expected split removed cell to align `let` after Unicode `− ` + tab expansion"
            );

            let right = split_row.right.as_ref().unwrap();
            let right_runs = hl.split_cell(at.id.hunk, right, Side::New);
            let right_rendered = format!("+ {}", right.text);
            let right_shifted = offset_runs_for_prefix(right_runs, "+".len() + 1, &right_rendered);
            assert!(
                right_shifted
                    .iter()
                    .any(|(r, s)| &right_rendered[r.clone()] == "let" && s.color == keyword_color),
                "expected split added cell to align `let` after ASCII `+ ` + tab expansion"
            );
        });

        // Switch to Unified mode and verify unified rows highlight accurately.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().diff_view = DiffViewMode::Unified;
        });
        frame(&app, &mut vcx);

        vcx.update(|_, cx| {
            let keyword_color = cx
                .theme()
                .highlight_theme
                .style("keyword")
                .and_then(|s| s.color);
            let app_ref = app.read(cx);
            let overlay = app_ref.tabs[app_ref.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let hctx = overlay.highlight_context(cx);

            let (unified, at) = overlay
                .rows
                .iter()
                .find_map(|r| match r {
                    DiffRow::Unified { row, at } if row.kind == LineKind::Added => Some((row, at)),
                    _ => None,
                })
                .expect("added unified row");

            let hl = hctx.for_standard(&snap, at);
            let runs = hl.unified_row(at.id.hunk, unified);
            assert!(
                runs.iter()
                    .any(|(r, s)| &unified.text[r.clone()] == "let" && s.color == keyword_color),
                "expected unified added row to highlight `let` with tab expansion"
            );
        });
    }

    #[gpui_kit::test]
    fn content_aware_diff_highlights_old_and_new_lines_with_active_theme(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness_with_tab(cx);
        let old_src = "/* header\n   comment */\nfn alpha() -> i32 {\n    let a = 1;\n    a\n}\n";
        let new_src = "/* header\n   comment */\nfn alpha() -> i32 {\n    let a = 2;\n    a\n}\n";

        let file = FileDiff {
            path: "src/alpha.rs".into(),
            old_path: None,
            status: FileStatus::Modified,
            added: 1,
            removed: 1,
            binary: false,
            truncated: None,
            hunks: vec![Hunk {
                header: "@@ -3,4 +3,4 @@".into(),
                lines: vec![
                    DiffLine {
                        kind: LineKind::Context,
                        old_no: Some(3),
                        new_no: Some(3),
                        text: "fn alpha() -> i32 {".into(),
                    },
                    DiffLine {
                        kind: LineKind::Removed,
                        old_no: Some(4),
                        new_no: None,
                        text: "    let a = 1;".into(),
                    },
                    DiffLine {
                        kind: LineKind::Added,
                        old_no: None,
                        new_no: Some(4),
                        text: "    let a = 2;".into(),
                    },
                    DiffLine {
                        kind: LineKind::Context,
                        old_no: Some(5),
                        new_no: Some(5),
                        text: "    a".into(),
                    },
                ],
            }],
        };
        let content_file = Arc::new(ContentFile {
            code: CodeDiff::from_decoded(
                lyrel_content_diff::structured_diff_bytes(
                    "a.rs",
                    "a.rs",
                    old_src.as_bytes().to_vec(),
                    new_src.as_bytes().to_vec(),
                )
                .unwrap(),
            ),
            status: FileStatus::Modified,
        });
        let snap = Arc::new(DiffSnapshot {
            root: PathBuf::from("/virtual-content"),
            source: DiffSource::Head,
            branch: "main".into(),
            files: vec![file],
            ..Default::default()
        });

        vcx.update(|_window, cx| {
            cx.global_mut::<Config>().diff_view = DiffViewMode::Content;
            cx.global_mut::<Config>().editor_diff_syntax_highlight = true;
            app.update(cx, |this, cx| {
                let active = this.tabs.active_index();
                let mut expanded = HashMap::new();
                expanded.insert("src/alpha.rs".into(), true);
                let mut content = HashMap::new();
                content.insert(
                    "src/alpha.rs".into(),
                    ContentState::Ready(Arc::clone(&content_file)),
                );
                this.tabs[active].diff_overlay = Some(DiffOverlayState {
                    block: None,
                    host_id: HostId::LOCAL,
                    cwd: PathBuf::from("/virtual-content"),
                    source: DiffSource::Head,
                    focus_handle: cx.focus_handle(),
                    load: DiffLoad::Ready(Arc::clone(&snap)),
                    loading: false,
                    expanded,
                    focus: Some("src/alpha.rs".into()),
                    preview: None,
                    preview_loading: None,
                    selection: None,
                    selecting: false,
                    content,
                    content_epoch: 0,
                    content_host: lyrel_ui_base::host_registry::HostRegistry::lookup(
                        cx,
                        HostId::LOCAL,
                    )
                    .as_ref()
                    .map(Arc::downgrade),
                    list: gpui_kit::ListState::new(0, gpui_kit::ListAlignment::Top, px(256.))
                        .with_uniform_item_height(DIFF_LINE_H),
                    rows: Rc::new(Vec::new()),
                    rows_key: None,
                    review: CodeReview::default(),
                    highlight_cache: Rc::new(std::cell::RefCell::new(
                        crate::ui::diff_highlight::DiffHighlightCache::default(),
                    )),
                    measurement: None,
                    epoch: None,
                });
                this.tabs[active].reveal_diff();
            });
        });
        frame(&app, &mut vcx);

        vcx.update(|_, cx| {
            let keyword_color = cx
                .theme()
                .highlight_theme
                .style("keyword")
                .and_then(|s| s.color);
            let app_ref = app.read(cx);
            let overlay = app_ref.tabs[app_ref.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let hctx = overlay.highlight_context(cx);

            let at = overlay
                .rows
                .iter()
                .find_map(|row| match row {
                    DiffRow::ContentSplit {
                        old: Some(3),
                        new: Some(3),
                        at,
                    } => Some(at),
                    _ => None,
                })
                .expect("changed content split row");
            let paint = hctx.for_content(at).unwrap();
            for (side, value) in [(Side::Old, "1"), (Side::New, "2")] {
                let text = expand_tabs(paint.code.line(side, 3));
                let runs = paint.line_runs(3, side, cx);
                assert!(
                    runs.iter()
                        .any(|(r, s)| &text[r.clone()] == "let" && s.color == keyword_color)
                );
                let colored = runs
                    .iter()
                    .filter(|(_, s)| s.background_color.is_some())
                    .collect::<Vec<_>>();
                assert_eq!(colored.len(), 1);
                assert_eq!(&text[colored[0].0.clone()], value);
                assert_eq!(
                    colored[0].1.background_color,
                    Some(cx.theme().warning.opacity(0.28))
                );
            }
        });
    }

    #[gpui_kit::test]
    fn toggling_diff_syntax_highlight_setting_switches_highlighting_on_and_off(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx) = harness_with_tab(cx);
        let snap = sample_rust_snapshot();

        vcx.update(|window, cx| {
            cx.global_mut::<Config>().diff_view = DiffViewMode::Split;
            cx.global_mut::<Config>().editor_diff_syntax_highlight = true;
            app.update(cx, |this, cx| {
                this.open_supplied_diff(
                    HostId::LOCAL,
                    Arc::clone(&snap),
                    Some("src/example.rs".into()),
                    window,
                    cx,
                );
                let active = this.tabs.active_index();
                this.tabs[active]
                    .diff_overlay
                    .as_mut()
                    .unwrap()
                    .expanded
                    .insert("src/example.rs".into(), true);
            });
        });
        frame(&app, &mut vcx);

        let highlighted_count = |vcx: &mut VisualTestContext| -> usize {
            vcx.update(|_, cx| {
                let app_ref = app.read(cx);
                let overlay = app_ref.tabs[app_ref.tabs.active_index()]
                    .diff_overlay
                    .as_ref()
                    .unwrap();
                let hctx = overlay.highlight_context(cx);
                overlay
                    .rows
                    .iter()
                    .filter_map(|r| match r {
                        DiffRow::Split { row, at, .. } => {
                            let hl = hctx.for_standard(&snap, at);
                            let right = row.right.as_ref()?;
                            Some(hl.split_cell(at.id.hunk, right, Side::New).len())
                        }
                        _ => None,
                    })
                    .sum()
            })
        };

        assert!(
            highlighted_count(&mut vcx) > 0,
            "diff highlighting should produce spans when enabled"
        );

        // Turn OFF.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().editor_diff_syntax_highlight = false;
        });
        frame(&app, &mut vcx);
        assert_eq!(
            highlighted_count(&mut vcx),
            0,
            "diff highlighting must produce zero spans when disabled"
        );

        // Turn back ON.
        vcx.update(|_, cx| {
            cx.global_mut::<Config>().editor_diff_syntax_highlight = true;
        });
        frame(&app, &mut vcx);
        assert!(
            highlighted_count(&mut vcx) > 0,
            "diff highlighting should resume cleanly when re-enabled"
        );
    }

    #[gpui_kit::test]
    fn circuit_breaker_degrades_minified_line_to_plain_text_in_overlay(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness_with_tab(cx);
        let minified = format!(
            "const bundle = \"{}\";",
            "x".repeat(MAX_HIGHLIGHT_LINE_BYTES + 128)
        );
        let snap = Arc::new(DiffSnapshot {
            root: PathBuf::from("/virtual-minified"),
            source: DiffSource::Patch {
                id: "minified-test".into(),
                label: None,
            },
            branch: "main".into(),
            files: vec![FileDiff {
                path: "dist/app.js".into(),
                old_path: None,
                status: FileStatus::Modified,
                added: 2,
                removed: 0,
                binary: false,
                truncated: None,
                hunks: vec![Hunk {
                    header: "@@ -0,0 +1,2 @@".into(),
                    lines: vec![
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: Some(1),
                            text: "const ok = 1;".into(),
                        },
                        DiffLine {
                            kind: LineKind::Added,
                            old_no: None,
                            new_no: Some(2),
                            text: minified,
                        },
                    ],
                }],
            }],
            ..Default::default()
        });

        vcx.update(|window, cx| {
            cx.global_mut::<Config>().diff_view = DiffViewMode::Unified;
            cx.global_mut::<Config>().editor_diff_syntax_highlight = true;
            app.update(cx, |this, cx| {
                this.open_supplied_diff(
                    HostId::LOCAL,
                    Arc::clone(&snap),
                    Some("dist/app.js".into()),
                    window,
                    cx,
                );
                let active = this.tabs.active_index();
                this.tabs[active]
                    .diff_overlay
                    .as_mut()
                    .unwrap()
                    .expanded
                    .insert("dist/app.js".into(), true);
            });
        });
        frame(&app, &mut vcx);

        vcx.update(|_, cx| {
            let app_ref = app.read(cx);
            let overlay = app_ref.tabs[app_ref.tabs.active_index()]
                .diff_overlay
                .as_ref()
                .unwrap();
            let hctx = overlay.highlight_context(cx);

            let unified_rows: Vec<(&UnifiedRow, &RowAt)> = overlay
                .rows
                .iter()
                .filter_map(|r| match r {
                    DiffRow::Unified { row, at } => Some((row, at)),
                    _ => None,
                })
                .collect();
            assert_eq!(unified_rows.len(), 2);

            let hl = hctx.for_standard(&snap, unified_rows[0].1);
            assert!(
                !hl.unified_row(unified_rows[0].1.id.hunk, unified_rows[0].0)
                    .is_empty(),
                "normal JS line should still highlight"
            );
            assert!(
                hl.unified_row(unified_rows[1].1.id.hunk, unified_rows[1].0)
                    .is_empty(),
                "ultra-long minified line must degrade to plain text"
            );
        });
    }
}
