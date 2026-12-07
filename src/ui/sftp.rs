use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, InteractiveElementExt as _, Sizable as _,
    h_flex, v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, Div, ExternalPaths, FontWeight, PathPromptOptions, SharedString,
    Stateful, Subscription, TestSupportExt as _, Window, div, prelude::*, px, rems,
};

use crate::daemon::protocol::{
    SftpEntry, SftpEntryKind, SftpJobProgress, SftpJobState, SftpOp, SftpOpResult,
    SftpTransferKind, SftpTransferSpec,
};
use crate::daemon::ssh::sftp::{remote_basename, remote_join, remote_parent, safe_local_name};
use crate::ui::app::LyrelApp;
use crate::ui::right_panel::{
    HEADING, META, ROW_FILL_RADIUS, ROW_GLYPH, ROW_INSET, TAB_ROW_HEIGHT, TEXT, TEXT_INSET,
};
use crate::ui::window_chrome::{CONTENT_INSET, TILE_GLYPH_SM, TILE_SIZE_SM, tile_trailing_inset};
use crate::legacy_terminal::sftp_client::SftpEndpoint;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use crate::legacy_terminal::route::SftpRoute;

mod revalidation;
mod selection;
mod tree;

#[cfg(test)]
mod cwd_tests;

#[cfg(test)]
mod live_refresh_tests;

#[cfg(test)]
mod path_row_tests;

/// A remote directory row: the local file tree's 26px row, on the panel's
/// `ROW_FILL_RADIUS`, so the Files tab keeps its rhythm whichever machine it
/// is showing.
const SFTP_ROW_H: f32 = 26.;

/// The gap between a row's icon, name and size — the file tree's.
const SFTP_ROW_GAP: f32 = 6.;

/// The transfer tray's disclosure chevron — the file tree's.
const TRAY_CHEVRON: f32 = 10.;

#[derive(Clone, Copy)]
enum SftpMenuAction {
    NewFolder,
    NewFile,
    UploadFiles,
    UploadFolders,
    GotoPath,
    GotoShellCwd,
    ToggleHistory,
}

pub(crate) enum SftpEdit {
    NewFolder(gpui_kit::Entity<InputState>),
    NewFile(gpui_kit::Entity<InputState>),
    Rename {
        original: String,
        input: gpui_kit::Entity<InputState>,
    },
    Chmod {
        path: String,
        readable: String,
        input: gpui_kit::Entity<InputState>,
    },
}

type SftpPaneKey = (Option<lyrel_ui_base::session::WorkspaceId>, u64);

// The file-only adapter runs in this GUI, outside the daemon pane ID space.
pub(super) fn next_files_pane_id(entity: gpui_kit::EntityId) -> u64 {
    entity.as_u64() | (1 << 63)
}

pub(crate) struct SftpPanelState {
    pub(crate) open_pane_id: Option<u64>,
    pub(crate) open_workspace: Option<crate::legacy_terminal::route::PaneWorkspace>,
    file_only: Option<SftpEndpoint>,
    open_host: Option<lyrel_ui_base::host_ops::SharedHost>,
    pub(crate) cwd: String,
    pub(crate) cwds: std::collections::HashMap<SftpPaneKey, String>,
    shell_cwds: std::collections::HashMap<SftpPaneKey, String>,
    /// The side panel has been closed since the browser last opened, so the
    /// next open is the user asking to look at files again rather than the
    /// browser following a pane switch. See [`sftp_start_dir`].
    pub(crate) panel_was_closed: bool,
    pub(crate) entries: Vec<SftpEntry>,
    children: std::collections::HashMap<String, Result<Vec<SftpEntry>, String>>,
    expanded: HashSet<String>,
    child_loads: std::collections::HashMap<String, u64>,
    child_generation: u64,
    selected: HashSet<String>,
    selection_anchor: Option<String>,
    focus_handle: gpui_kit::FocusHandle,
    pub(crate) filter_input: gpui_kit::Entity<InputState>,
    pub(crate) error: Option<String>,
    pub(crate) jobs: Vec<SftpJobProgress>,
    /// Why the last transfer poll came back empty-handed, if it did.
    ///
    /// Kept apart from `error`, which blanks the directory listing: a poll
    /// that could not reach the daemon says nothing about the listing already
    /// on screen, and the transfer tray is the only place it belongs.
    jobs_error: Option<String>,
    /// Uploads this panel started whose landing it has not listed yet.
    ///
    /// An upload is written to `<name>.lyrel-upload-<hex>` and renamed into
    /// place at the very end, so any listing taken while one is in flight
    /// shows the temporary name. These are the jobs a listing is owed to.
    uploads_awaiting_listing: HashSet<u64>,
    /// Local names handed to a download that has not created its file yet.
    /// Two quick downloads of the same remote file would otherwise both find
    /// the name free and the second would write over the first.
    claimed_downloads: HashSet<PathBuf>,
    dismissed_jobs: HashSet<u64>,
    show_history: bool,
    tray_expanded: bool,
    pub(crate) loading: bool,
    nav_gen: u64,
    pub(crate) editing: Option<SftpEdit>,
    editing_sub: Vec<Subscription>,
    pub(crate) editing_path: Option<gpui_kit::Entity<InputState>>,
    editing_path_sub: Vec<Subscription>,
    pub(crate) poll_gen: u64,
    /// Files-page visibility changes retire only quiet listings, not navigation.
    refresh_gen: u64,
    scroll: gpui_kit::ScrollHandle,
    /// The path row's breadcrumb lane scrolls horizontally; its tail — the
    /// current directory — is re-revealed there on navigation and resize.
    path_scroll: gpui_kit::ScrollHandle,
    /// Lane width the breadcrumb reveal last ran against. A different width
    /// means a resize or panel change clipped (or will clip) the tail.
    path_lane_width: Option<gpui_kit::Pixels>,
    /// The cwd the breadcrumb reveal last ran against.
    revealed_cwd: Option<String>,
    transfers_scroll: gpui_kit::ScrollHandle,
    _subs: Vec<Subscription>,
    #[cfg(test)]
    pub(crate) last_upload_specs: Vec<SftpTransferSpec>,
}

impl SftpPanelState {
    fn navigation_is_current(&self, pane_id: u64, generation: u64) -> bool {
        self.open_pane_id == Some(pane_id) && self.nav_gen == generation
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<LyrelApp>) -> Self {
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lyrel_ui_base::i18n::t(
                lyrel_ui_base::i18n::L10nKey::SearchFiles,
            ))
        });
        let sub = cx.subscribe_in(&filter_input, window, |_this, _input, ev, _w, cx| {
            if matches!(ev, gpui_kit::component::input::InputEvent::Change) {
                cx.notify();
            }
        });
        Self {
            open_pane_id: None,
            open_workspace: None,
            file_only: None,
            open_host: None,
            cwd: "/".to_string(),
            cwds: std::collections::HashMap::new(),
            shell_cwds: std::collections::HashMap::new(),
            panel_was_closed: true,
            entries: Vec::new(),
            children: std::collections::HashMap::new(),
            expanded: HashSet::new(),
            child_loads: std::collections::HashMap::new(),
            child_generation: 0,
            selected: HashSet::new(),
            selection_anchor: None,
            focus_handle: cx.focus_handle(),
            filter_input,
            error: None,
            jobs: Vec::new(),
            jobs_error: None,
            uploads_awaiting_listing: HashSet::new(),
            claimed_downloads: HashSet::new(),
            dismissed_jobs: HashSet::new(),
            show_history: false,
            tray_expanded: false,
            loading: false,
            nav_gen: 0,
            editing: None,
            editing_sub: Vec::new(),
            editing_path: None,
            editing_path_sub: Vec::new(),
            poll_gen: 0,
            refresh_gen: 0,
            scroll: gpui_kit::ScrollHandle::new(),
            path_scroll: gpui_kit::ScrollHandle::new(),
            path_lane_width: None,
            revealed_cwd: None,
            transfers_scroll: gpui_kit::ScrollHandle::new(),
            _subs: vec![sub],
            #[cfg(test)]
            last_upload_specs: Vec::new(),
        }
    }
}

/// Of the uploads a listing is owed to, the ones that are still writing.
///
/// A job that has dropped off the list entirely counts as done: whether it
/// finished, failed or was trimmed from the history, it is not going to rename
/// anything into place later.
fn uploads_still_running(owed: &HashSet<u64>, jobs: &[SftpJobProgress]) -> HashSet<u64> {
    owed.iter()
        .copied()
        .filter(|id| {
            jobs.iter()
                .find(|job| job.job_id == *id)
                .is_some_and(|job| job.state == SftpJobState::Running)
        })
        .collect()
}

/// What the tray shows after a poll: the jobs to draw, and the failure to say
/// out loud beside them.
///
/// A poll that failed used to come back as an empty `Vec`, which reads as "the
/// transfers are all gone" — the tray disappeared and every upload the panel
/// was waiting on counted as landed. Over a link that is down that is not a
/// blink but the permanent answer, so a failure keeps the previous list and is
/// reported instead of replacing it.
fn apply_poll(
    previous: Vec<SftpJobProgress>,
    reply: Result<Vec<SftpJobProgress>, String>,
) -> (Vec<SftpJobProgress>, Option<String>) {
    match reply {
        Ok(jobs) => (jobs, None),
        Err(e) => (previous, Some(e)),
    }
}

fn is_dir_like(e: &SftpEntry) -> bool {
    matches!(e.kind, SftpEntryKind::Dir)
        || (matches!(e.kind, SftpEntryKind::Symlink) && e.target_is_dir)
}

pub(crate) fn sorted_filtered_entries<'a>(
    entries: &'a [SftpEntry],
    filter: &str,
) -> Vec<&'a SftpEntry> {
    let needle = filter.to_lowercase();
    let mut out: Vec<&SftpEntry> = entries
        .iter()
        .filter(|e| needle.is_empty() || e.name.to_lowercase().contains(&needle))
        .collect();
    out.sort_by(|a, b| {
        let (ad, bd) = (is_dir_like(a), is_dir_like(b));
        bd.cmp(&ad)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

pub(crate) fn breadcrumb_segments(path: &str) -> Vec<(String, String)> {
    let mut out = vec![("/".to_string(), "/".to_string())];
    let mut acc = String::new();
    for comp in path.split('/').filter(|s| !s.is_empty()) {
        acc.push('/');
        acc.push_str(comp);
        out.push((comp.to_string(), acc.clone()));
    }
    out
}

pub(crate) fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}

fn mode_string(mode: u32) -> String {
    let rwx = |bits: u32| {
        format!(
            "{}{}{}",
            if bits & 0o4 != 0 { 'r' } else { '-' },
            if bits & 0o2 != 0 { 'w' } else { '-' },
            if bits & 0o1 != 0 { 'x' } else { '-' },
        )
    };
    format!(
        "{}{}{}",
        rwx((mode >> 6) & 0o7),
        rwx((mode >> 3) & 0o7),
        rwx(mode & 0o7)
    )
}

fn local_home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn local_download_dir() -> PathBuf {
    local_home().join("Downloads")
}

/// `dir/name`, or the first `dir/name (n)` that is not taken. A dotfile keeps
/// its leading dot and gets the number on the end, the way the OS numbers one.
///
/// `claimed` names the downloads already in flight: their files do not exist
/// yet, so the filesystem alone would hand the same name out twice. `None`
/// means every name in range is spoken for — better to say so than to return
/// one of them and quietly overwrite it.
pub(crate) fn free_local_path(
    dir: &Path,
    name: &str,
    claimed: &HashSet<PathBuf>,
    dir_like: bool,
) -> Option<PathBuf> {
    let taken = |p: &PathBuf| p.exists() || claimed.contains(p);
    let first = dir.join(name);
    if !taken(&first) {
        return Some(first);
    }
    // A directory keeps its whole name — a dot in `docs.v2` is not a file
    // extension the way Windows numbers folders.
    let (stem, ext) = if dir_like {
        (name.to_owned(), None)
    } else {
        let path = Path::new(name);
        (
            path.file_stem()
                .map(|e| e.to_string_lossy().to_string())
                .unwrap_or_else(|| name.to_string()),
            path.extension().map(|e| e.to_string_lossy().to_string()),
        )
    };
    (2..1000u32)
        .map(|n| match &ext {
            Some(ext) => dir.join(format!("{stem} ({n}).{ext}")),
            None => dir.join(format!("{stem} ({n})")),
        })
        .find(|candidate| !taken(candidate))
}

/// What a row's context menu needs beyond the menu it extends: the entry it
/// belongs to, the flags derived from that entry, and the state its items act on.
struct SftpDragGhost {
    name: String,
}

impl gpui_kit::Render for SftpDragGhost {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded(ROW_FILL_RADIUS)
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .text_size(rems(TEXT))
            .text_color(cx.theme().foreground)
            .child(self.name.clone())
    }
}

struct SftpRowMenuContext<'a> {
    entry: &'a tree::SftpTarget,
    dir_like: bool,
    is_symlink: bool,
    app: &'a gpui_kit::WeakEntity<LyrelApp>,
    paste_into: String,
    can_paste: bool,
}

fn shared_sftp_writer(
    ssh: lyrel_wire::terminal::SshHost,
) -> Option<
    impl Fn(
        String,
        &[u8],
        lyrel_core::host::WriteBaseline,
    ) -> std::io::Result<lyrel_core::host::DocumentWrite>
    + Send
    + Sync,
> {
    use lyrel_core::host::{DocumentVersion, DocumentWrite, WriteBaseline};
    use lyrel_wire::file::{Baseline, Host, Reply, Version};
    use std::io;

    let state = lyrel_core::core::config::config_dir_path()?.join("next-terminal");
    let writer = lyrel_client::FileWriter::new(state.clone(), Host::Bare(ssh.clone()));
    Some(move |path, bytes: &[u8], baseline| {
        let best_effort = lyrel_core::core::config::saved_ssh_profiles().is_some_and(|profiles| {
            profiles.into_iter().any(|profile| {
                profile.best_effort_sftp
                    && profile.host == ssh.host
                    && profile.port == ssh.port
                    && profile.user == ssh.user
            })
        });
        let (baseline, kind) = match baseline {
            WriteBaseline::Version(version) => (
                Baseline::Version(Version {
                    len: version.byte_len(),
                    sha256: version.sha256(),
                }),
                io::ErrorKind::Unsupported,
            ),
            WriteBaseline::Missing => (Baseline::Missing, io::ErrorKind::Other),
            WriteBaseline::Overwrite => (Baseline::Overwrite, io::ErrorKind::Other),
        };
        crate::ui::next_terminal::connect_local(&state, false).map_err(io::Error::other)?;
        match writer
            .save(path, baseline, bytes, best_effort)
            .map_err(|error| io::Error::new(kind, error))?
        {
            Reply::Saved(version) => Ok(DocumentWrite::Saved {
                version: DocumentVersion::from_digest(version.len, version.sha256),
                mtime: None,
            }),
            Reply::Conflict => Ok(DocumentWrite::Conflict { mtime: None }),
            Reply::Unchanged => Err(io::Error::other(
                "The previous save did not change the file. Save again to retry.",
            )),
            Reply::Unresolved => Err(io::Error::other(
                "The save result is unknown. Reconnect and save again to verify the file first.",
            )),
            _ => Err(io::Error::other("unexpected document writer reply")),
        }
    })
}

impl LyrelApp {
    pub(crate) fn toggle_sftp(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use lyrel_core::core::config::RightPanelTab;
        if self.right_panel_visible && self.right_panel_tab == RightPanelTab::Files {
            self.toggle_right_panel(cx);
            return;
        }
        self.set_right_panel_tab(RightPanelTab::Files, window, cx);
    }

    pub(crate) fn sftp_sync_pane(
        &mut self,
        pane_id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(pane_id) = pane_id else {
            if self.sftp_panel.open_pane_id.is_some() {
                self.sftp_close_browser(cx);
            }
            return false;
        };
        let workspace_id = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.detail_pane(window, cx))
            .and_then(|pane| pane.read(cx).workspace().map(|ws| ws.workspace));
        if self.sftp_panel.open_pane_id != Some(pane_id)
            || self
                .sftp_panel
                .open_workspace
                .as_ref()
                .map(|ws| ws.workspace)
                != workspace_id
        {
            self.sftp_open_at(pane_id, window, cx);
        } else if let Some(cwd) = self.pane_shell_cwd(pane_id, window, cx) {
            let key = (workspace_id, pane_id);
            if self.sftp_panel.shell_cwds.get(&key) != Some(&cwd) {
                self.sftp_panel.shell_cwds.insert(key, cwd.clone());
                self.sftp_navigate(cwd, cx);
            }
        }
        true
    }

    pub(crate) fn sftp_close_browser(&mut self, cx: &mut Context<Self>) {
        self.sftp_panel.open_pane_id = None;
        self.sftp_panel.entries.clear();
        self.sftp_panel.clear_tree();
        self.sftp_panel.selected.clear();
        self.sftp_panel.selection_anchor = None;
        self.sftp_panel.error = None;
        // No `Window` here, and none needed: the browser itself is going away
        // or being re-pointed at another pane, so focus is settled by whoever
        // did that, not by the form.
        let _ = self.sftp_close_edit();
        self.sftp_panel.editing_path = None;
        self.sftp_panel.editing_path_sub.clear();
        self.sftp_panel.jobs.clear();
        self.sftp_panel.jobs_error = None;
        self.sftp_panel.open_workspace = None;
        self.sftp_panel.file_only = None;
        self.sftp_panel.open_host = None;
        self.sftp_panel.nav_gen = self.sftp_panel.nav_gen.wrapping_add(1);
        self.sftp_panel.loading = false;
        self.sftp_panel.poll_gen = self.sftp_panel.poll_gen.wrapping_add(1);
        cx.notify();
    }

    fn sftp_route(&self) -> SftpEndpoint {
        self.sftp_panel.file_only.clone().unwrap_or_else(|| {
            SftpRoute::new(
                self.sftp_panel.open_pane_id.unwrap_or_default(),
                self.sftp_panel.open_workspace.clone(),
            )
            .into()
        })
    }

    fn pane_workspace(
        &self,
        pane_id: u64,
        window: &Window,
        cx: &App,
    ) -> Option<crate::legacy_terminal::route::PaneWorkspace> {
        let leaf = self
            .tabs
            .get(self.tabs.active_index())?
            .detail_pane(window, cx)?;
        let leaf = leaf.read(cx);
        (leaf.pane_id == pane_id).then(|| leaf.workspace().cloned())?
    }

    fn sftp_open_at(&mut self, pane_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.sftp_panel.open_pane_id = Some(pane_id);
        self.sftp_panel.open_workspace = self.pane_workspace(pane_id, window, cx);
        let bare = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.command_target(window, cx))
            .and_then(|slot| match slot {
                crate::ui::pane::PaneSlot::Next(view)
                    if next_files_pane_id(view.entity_id()) == pane_id =>
                {
                    view.read(cx)
                        .bare_files()
                        .map(|(spec, host)| (Box::new(spec.clone()), host.clone()))
                }
                _ => None,
            });
        let bare_writer = bare.map(|(spec, host)| {
            self.sftp_panel.file_only = Some(SftpEndpoint::bare(pane_id, spec));
            host
        });
        if bare_writer.is_none() {
            self.sftp_panel.file_only = None;
        }
        let host = crate::ui::sftp_host::SftpHost::new(self.sftp_route());
        let writer = self
            .tabs
            .get(self.tabs.active_index())
            .and_then(|tab| tab.detail_pane(window, cx))
            .and_then(|view| {
                let view = view.read(cx);
                (view.pane_id == pane_id).then(|| view.ssh_spec()).flatten()
            })
            .and_then(|spec| crate::ui::app::next_ssh_host(&spec))
            .or(bare_writer)
            .and_then(shared_sftp_writer);
        let host = match writer {
            Some(writer) => host.with_document_writer(writer),
            None => host,
        };
        self.sftp_panel.open_host = Some(std::sync::Arc::new(host));
        self.sftp_panel.nav_gen = self.sftp_panel.nav_gen.wrapping_add(1);
        self.sftp_panel.entries.clear();
        self.sftp_panel.clear_tree();
        self.sftp_panel.selected.clear();
        self.sftp_panel.selection_anchor = None;
        self.sftp_panel.error = None;
        // No `Window` here, and none needed: the browser itself is going away
        // or being re-pointed at another pane, so focus is settled by whoever
        // did that, not by the form.
        let _ = self.sftp_close_edit();
        self.sftp_panel.editing_path = None;
        self.sftp_panel.editing_path_sub.clear();
        self.sftp_panel.show_history = false;
        self.sftp_poll_jobs(cx);
        self.sftp_start_polling(cx);

        let fresh_open = std::mem::take(&mut self.sftp_panel.panel_was_closed);
        let key = (
            self.sftp_panel
                .open_workspace
                .as_ref()
                .map(|ws| ws.workspace),
            pane_id,
        );
        let remembered = self.sftp_panel.cwds.get(&key).cloned();
        let shell = self.pane_shell_cwd(pane_id, window, cx);
        let shell_changed = shell
            .as_ref()
            .is_some_and(|cwd| self.sftp_panel.shell_cwds.get(&key) != Some(cwd));
        if let Some(cwd) = shell.as_ref() {
            self.sftp_panel.shell_cwds.insert(key, cwd.clone());
        }
        if let Some(start) = sftp_start_dir(fresh_open || shell_changed, shell, remembered) {
            self.sftp_navigate(start, cx);
            return;
        }
        self.sftp_navigate_login_dir(pane_id, cx);
    }

    fn sftp_navigate_login_dir(&mut self, pane_id: u64, cx: &mut Context<Self>) {
        self.sftp_panel.loading = true;
        let route = self.sftp_route();
        let generation = self.sftp_panel.nav_gen;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { route.op(SftpOp::Realpath { path: ".".into() }) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.sftp_panel.navigation_is_current(pane_id, generation) {
                    return;
                }
                let home = match result {
                    SftpOpResult::Link(path) if path.starts_with('/') => path,
                    _ => "/".to_string(),
                };
                this.sftp_navigate(home, cx);
            });
        })
        .detach();
    }

    fn pane_shell_cwd(&self, pane_id: u64, window: &Window, cx: &App) -> Option<String> {
        let leaf = self
            .tabs
            .get(self.tabs.active_index())?
            .detail_pane(window, cx)?;
        let leaf = leaf.read(cx);
        if leaf.pane_id != pane_id {
            return None;
        }
        let path = leaf
            .agent_session()
            .and_then(|session| session.cwd)
            .or_else(|| leaf.cwd())?;
        let s = path.to_string_lossy().to_string();
        s.starts_with('/').then_some(s)
    }

    pub(crate) fn sftp_navigate(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(pane_id) = self.sftp_panel.open_pane_id else {
            return;
        };
        self.sftp_panel.nav_gen = self.sftp_panel.nav_gen.wrapping_add(1);
        self.sftp_panel.child_loads.clear();
        let generation = self.sftp_panel.nav_gen;
        self.sftp_panel.loading = true;
        cx.notify();

        let list_path = path.clone();
        let route = self.sftp_route();
        let key = (route.workspace().map(|ws| ws.workspace), pane_id);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { route.list(&list_path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.sftp_panel.navigation_is_current(pane_id, generation) {
                    return;
                }
                this.sftp_panel.loading = false;
                match result {
                    Ok(mut entries) => {
                        entries.sort_by(|a, b| a.name.cmp(&b.name));
                        if this.sftp_panel.cwd != path {
                            this.sftp_panel.selected.clear();
                            this.sftp_panel.selection_anchor = None;
                            this.sftp_panel.clear_tree();
                        }
                        this.sftp_panel.cwds.insert(key, path.clone());
                        this.sftp_panel.cwd = path;
                        this.sftp_panel.entries = entries;
                        this.sftp_panel.prune_tree();
                        this.sftp_panel.error = None;
                        this.sftp_panel.editing_path = None;
                        this.sftp_panel.editing_path_sub.clear();
                    }
                    Err(e) => {
                        this.sftp_panel.error = Some(e);
                    }
                }
                this.sftp_refresh_expanded(cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn sftp_refresh(&mut self, cx: &mut Context<Self>) {
        let cwd = self.sftp_panel.cwd.clone();
        self.sftp_navigate(cwd, cx);
    }

    pub(crate) fn sftp_up(&mut self, cx: &mut Context<Self>) {
        let parent = remote_parent(&self.sftp_panel.cwd);
        self.sftp_navigate(parent, cx);
    }

    pub(crate) fn sftp_begin_edit_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp_panel.open_pane_id.is_none() {
            return;
        }
        let cwd = self.sftp_panel.cwd.clone();
        let input = crate::legacy_terminal::prefill::filled_box(cwd, window, cx);
        input.update(cx, |s, cx| s.focus(window, cx));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, _window, cx| match ev {
                InputEvent::PressEnter { .. } => this.sftp_commit_edit_path(cx),
                InputEvent::Blur => this.sftp_cancel_edit_path(cx),
                _ => {}
            },
        );
        self.sftp_panel.editing_path = Some(input);
        self.sftp_panel.editing_path_sub = vec![sub];
        cx.notify();
    }

    pub(crate) fn sftp_commit_edit_path(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.sftp_panel.editing_path.take() else {
            return;
        };
        self.sftp_panel.editing_path_sub.clear();
        let value = input.read(cx).value().trim().to_string();
        if value.is_empty() {
            cx.notify();
            return;
        }
        self.sftp_navigate(value, cx);
    }

    pub(crate) fn sftp_cancel_edit_path(&mut self, cx: &mut Context<Self>) {
        self.sftp_panel.editing_path = None;
        self.sftp_panel.editing_path_sub.clear();
        cx.notify();
    }

    pub(crate) fn sftp_clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sftp_panel
            .filter_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        cx.notify();
    }

    /// Directories disclose their children without changing the browser root;
    /// files open on the same remote Host as editing and transfers.
    fn sftp_open_entry(
        &mut self,
        entry: tree::SftpTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = entry.path.clone();
        if is_dir_like(&entry) {
            self.sftp_toggle_directory(target, cx);
        } else if let Some(host) = self.sftp_editor_host(cx) {
            self.editor_open_on_host(host, Path::new(&target), window, cx);
        }
    }

    /// The [`Host`] the editor reads and saves this pane's files through.
    ///
    /// A workspace pane already keeps a [`RemoteHost`] in `HostRegistry`;
    /// preferring it gives the editor every capability the link supports —
    /// versioned segmented reads for books, read-only SQLite browsing,
    /// watching — none of which the bare SFTP channel can carry. The SFTP
    /// host remains the answer only for a pane without a workspace, where it
    /// is the only channel there is.
    ///
    /// The SFTP host is handed to the editor rather than filed in
    /// `HostRegistry`: that table means "a machine this window has a link
    /// to", and its entries are listed as machines and swept when no
    /// workspace is left holding one. An SFTP channel borrowed from a pane is
    /// neither, so the buffer holds the host itself and stays saveable for as
    /// long as it is open.
    ///
    /// [`Host`]: lyrel_ui_base::host_ops::Host
    /// [`RemoteHost`]: lyrel_core::host::remote::RemoteHost
    fn sftp_editor_host(&self, cx: &gpui_kit::App) -> Option<lyrel_ui_base::host_ops::SharedHost> {
        self.sftp_panel.open_pane_id?;
        if let Some(host) = self.sftp_panel.open_workspace.as_ref().and_then(|ws| {
            lyrel_ui_base::host_registry::HostRegistry::lookup(cx, ws.target.host_id())
        }) {
            return Some(host);
        }
        self.sftp_panel.open_host.clone().or_else(|| {
            Some(std::sync::Arc::new(crate::ui::sftp_host::SftpHost::new(
                self.sftp_route(),
            )))
        })
    }

    fn sftp_download_entry(&mut self, entry: tree::SftpTarget, cx: &mut Context<Self>) {
        let Some(pane_id) = self.sftp_panel.open_pane_id else {
            return;
        };
        if !safe_local_name(&entry.name) {
            self.sftp_panel.error = Some(t_fmt(
                L10nKey::SftpErrorUnsafeRemoteName,
                &[("name", &format!("{:?}", entry.name))],
            ));
            cx.notify();
            return;
        }
        let remote = entry.path.clone();
        // Downloading twice used to write over the first copy without a word.
        // Browsers answer this by numbering the second one; that keeps the
        // gesture one click and still cannot lose a file.
        //
        // A claim outlives its transfer only until the file lands, at which
        // point `exists()` speaks for it and re-downloading something the user
        // has since deleted starts again from the plain name.
        self.sftp_panel.claimed_downloads.retain(|p| !p.exists());
        let Some(local) = free_local_path(
            &local_download_dir(),
            &entry.name,
            &self.sftp_panel.claimed_downloads,
            is_dir_like(&entry),
        ) else {
            self.sftp_panel.error = Some(t_fmt(
                L10nKey::SftpErrorNoFreeLocalName,
                &[("name", &entry.name)],
            ));
            cx.notify();
            return;
        };
        self.sftp_panel.claimed_downloads.insert(local.clone());
        // A link pointing at a directory needs the recursive walk too: the
        // daemon stats through the link and refuses a non-recursive dir.
        let recursive = is_dir_like(&entry);
        let spec = SftpTransferSpec {
            pane_id,
            kind: SftpTransferKind::Download,
            local,
            remote,
            recursive,
        };
        match self.sftp_route().transfer_start(spec) {
            Ok(_) => self.sftp_panel.error = None,
            Err(e) => self.sftp_panel.error = Some(e),
        }
        self.sftp_poll_jobs(cx);
        self.sftp_start_polling(cx);
    }

    fn sftp_delete_entry(
        &mut self,
        entry: tree::SftpTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.sftp_panel.selected.contains(&entry.path) {
            self.sftp_panel.selected.clear();
            self.sftp_panel.selected.insert(entry.path);
        }
        self.sftp_delete_selection(window, cx);
    }

    fn sftp_follow_symlink(&mut self, entry: tree::SftpTarget, cx: &mut Context<Self>) {
        let Some(pane_id) = self.sftp_panel.open_pane_id else {
            return;
        };
        let cwd = remote_parent(&entry.path);
        let path = entry.path.clone();
        let route = self.sftp_route();
        self.sftp_panel.nav_gen = self.sftp_panel.nav_gen.wrapping_add(1);
        let generation = self.sftp_panel.nav_gen;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { route.op(SftpOp::Readlink { path }) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !this.sftp_panel.navigation_is_current(pane_id, generation) {
                    return;
                }
                match result {
                    SftpOpResult::Link(target) => {
                        let resolved = if target.starts_with('/') {
                            target
                        } else {
                            remote_join(&cwd, &target)
                        };
                        let dest = if entry.target_is_dir {
                            resolved
                        } else {
                            remote_parent(&resolved)
                        };
                        this.sftp_navigate(dest, cx);
                    }
                    SftpOpResult::Error(e) => {
                        this.sftp_panel.error = Some(e);
                        cx.notify();
                    }
                    _ => {}
                }
            });
        })
        .detach();
    }

    /// Takes a `Window` only so the success arm can hand the focus back: the
    /// form is still up, still holding the caret, while the far side works.
    fn sftp_run_op(
        &mut self,
        pane_id: u64,
        op: SftpOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = self.sftp_route();
        cx.spawn_in(window, async move |this, cx| {
            let result = cx.background_spawn(async move { route.op(op) }).await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.sftp_panel.open_pane_id != Some(pane_id) {
                    return;
                }
                match result {
                    SftpOpResult::Error(e) => {
                        this.sftp_panel.error = Some(e);
                        cx.notify();
                    }
                    _ => {
                        this.sftp_close_edit_in(window, cx);
                        this.sftp_refresh(cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Puts one of the four edit forms up, ready to type into.
    ///
    /// Every other box in the app opens focused and answers Return; these four
    /// opened cold, so naming a new folder meant clicking into the field
    /// first, and Return did nothing once you had.
    fn sftp_open_edit(
        &mut self,
        input: gpui_kit::Entity<InputState>,
        edit: SftpEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        input.update(cx, |s, cx| s.focus(window, cx));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => this.sftp_commit_edit(window, cx),
                // OK is disabled while the box is empty, so the form has to
                // redraw as the name is typed.
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        self.sftp_panel.editing = Some(edit);
        self.sftp_panel.editing_sub = vec![sub];
        cx.notify();
    }

    pub(crate) fn sftp_begin_new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lyrel_ui_base::i18n::t(
                lyrel_ui_base::i18n::L10nKey::NewFolderName,
            ))
        });
        self.sftp_open_edit(input.clone(), SftpEdit::NewFolder(input), window, cx);
    }

    pub(crate) fn sftp_begin_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(lyrel_ui_base::i18n::t(
                lyrel_ui_base::i18n::L10nKey::NewFileName,
            ))
        });
        self.sftp_open_edit(input.clone(), SftpEdit::NewFile(input), window, cx);
    }

    pub(crate) fn sftp_begin_rename(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = crate::legacy_terminal::prefill::filled_box(remote_basename(&name), window, cx);
        let edit = SftpEdit::Rename {
            original: name,
            input: input.clone(),
        };
        self.sftp_open_edit(input, edit, window, cx);
    }

    fn sftp_begin_chmod(
        &mut self,
        entry: tree::SftpTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let octal = format!("{:o}", entry.permissions & 0o777);
        let readable = mode_string(entry.permissions);
        let path = entry.path.clone();
        let input = crate::legacy_terminal::prefill::filled_box(octal, window, cx);
        let edit = SftpEdit::Chmod {
            path,
            readable,
            input: input.clone(),
        };
        self.sftp_open_edit(input, edit, window, cx);
    }

    /// Takes the form down and drops the subscription that was listening to
    /// its box. The two travel together — a live subscription on a box nothing
    /// is showing would answer Return for a form that is gone.
    ///
    /// Reports whether a form was actually up, because the box owned the focus
    /// and whoever tore it down has to hand the focus back. It did not, so
    /// naming a folder and then pressing Escape left the focus on an element
    /// that no longer existed and the next keystroke went nowhere until you
    /// clicked. `ssh_prompt` asserts in a comment *and* a test that every
    /// overlay in the app hands focus back on the way out; these four forms
    /// were the counterexample.
    #[must_use]
    fn sftp_close_edit(&mut self) -> bool {
        let was_open = self.sftp_panel.editing.is_some();
        self.sftp_panel.editing = None;
        self.sftp_panel.editing_sub.clear();
        was_open
    }

    /// `sftp_close_edit` plus the focus hand-back, for the callers that have a
    /// `Window` to hand it back with.
    fn sftp_close_edit_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sftp_close_edit() {
            self.focus_active(window, cx);
        }
    }

    pub(crate) fn sftp_cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sftp_close_edit_in(window, cx);
        cx.notify();
    }

    pub(crate) fn sftp_commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pane_id) = self.sftp_panel.open_pane_id else {
            return;
        };
        let op = match &self.sftp_panel.editing {
            Some(SftpEdit::NewFolder(input)) => {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return;
                }
                Some(SftpOp::Mkdir {
                    path: remote_join(&self.sftp_panel.cwd, &name),
                })
            }
            Some(SftpEdit::NewFile(input)) => {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() {
                    return;
                }
                Some(SftpOp::CreateFile {
                    path: remote_join(&self.sftp_panel.cwd, &name),
                })
            }
            Some(SftpEdit::Rename { original, input }) => {
                let name = input.read(cx).value().trim().to_string();
                if name.is_empty() || name == remote_basename(original) {
                    self.sftp_close_edit_in(window, cx);
                    cx.notify();
                    return;
                }
                Some(SftpOp::Rename {
                    from: original.clone(),
                    to: remote_join(&remote_parent(original), &name),
                })
            }
            Some(SftpEdit::Chmod { path, input, .. }) => {
                match u32::from_str_radix(input.read(cx).value().trim(), 8) {
                    Ok(mode) => Some(SftpOp::Chmod {
                        path: path.clone(),
                        mode,
                    }),
                    Err(_) => {
                        self.sftp_panel.error =
                            Some(t(L10nKey::SftpErrorInvalidOctalMode).to_string());
                        cx.notify();
                        return;
                    }
                }
            }
            None => None,
        };
        if let Some(op) = op {
            self.sftp_run_op(pane_id, op, window, cx);
        }
    }

    fn sftp_pick_upload(
        &mut self,
        directories: bool,
        into: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sftp_panel.open_pane_id.is_none() {
            return;
        }
        let generation = self.sftp_panel.nav_gen;
        let directory = into.unwrap_or_else(|| self.sftp_panel.cwd.clone());
        let route = self.sftp_route();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: !directories,
            directories,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let entries = cx
                    .background_spawn(async move {
                        route.list(&directory).map(|entries| (directory, entries))
                    })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if this.sftp_panel.nav_gen == generation {
                        match entries {
                            Ok((directory, entries)) => {
                                let clashes = Self::sftp_upload_clashes(&paths, &entries);
                                this.sftp_confirm_upload(paths, directory, clashes, window, cx);
                            }
                            Err(error) => {
                                this.sftp_panel.error = Some(error);
                                cx.notify();
                            }
                        }
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn sftp_upload_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.sftp_panel.cwd.clone();
        self.sftp_upload_paths_to(paths, dir, window, cx);
    }

    pub(crate) fn sftp_upload_paths_to(
        &mut self,
        paths: Vec<PathBuf>,
        directory: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = if directory == self.sftp_panel.cwd {
            self.sftp_panel.entries.as_slice()
        } else {
            self.sftp_panel
                .children
                .get(&directory)
                .and_then(|res| res.as_deref().ok())
                .unwrap_or(&[])
        };
        let clashes = Self::sftp_upload_clashes(&paths, entries);
        self.sftp_confirm_upload(paths, directory, clashes, window, cx);
    }

    fn sftp_upload_clashes(paths: &[PathBuf], entries: &[SftpEntry]) -> Vec<String> {
        paths
            .iter()
            .filter_map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .filter(|name| entries.iter().any(|entry| &entry.name == name))
            .collect()
    }

    fn sftp_confirm_upload(
        &mut self,
        paths: Vec<PathBuf>,
        directory: String,
        clashes: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if clashes.is_empty() {
            self.sftp_upload_paths_confirmed(paths, directory, cx);
            return;
        }
        let names = match clashes.len() {
            1..=3 => clashes.join(", "),
            _ => format!("{}, …", clashes[..3].join(", ")),
        };
        let body = lyrel_ui_base::i18n::t_plural(
            L10nKey::SftpReplaceBody,
            clashes.len(),
            &[("names", &names)],
        );
        let answer = window.prompt(
            gpui_kit::PromptLevel::Warning,
            t(L10nKey::SftpReplaceTitle),
            Some(&body),
            &crate::ui::confirm_answers(t(L10nKey::Replace), t(L10nKey::Cancel)),
            cx,
        );
        let generation = self.sftp_panel.nav_gen;
        cx.spawn_in(window, async move |this, cx| {
            let Ok(0) = answer.await else { return };
            let _ = this.update(cx, |this, cx| {
                if this.sftp_panel.nav_gen == generation {
                    this.sftp_upload_paths_confirmed(paths, directory, cx);
                }
            });
        })
        .detach();
    }

    fn sftp_upload_paths_confirmed(
        &mut self,
        paths: Vec<PathBuf>,
        cwd: String,
        cx: &mut Context<Self>,
    ) {
        let Some(pane_id) = self.sftp_panel.open_pane_id else {
            return;
        };
        for path in paths {
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let recursive = path.is_dir();
            let spec = SftpTransferSpec {
                pane_id,
                kind: SftpTransferKind::Upload,
                local: path,
                remote: remote_join(&cwd, &name),
                recursive,
            };
            #[cfg(test)]
            self.sftp_panel.last_upload_specs.push(spec.clone());
            match self.sftp_route().transfer_start(spec) {
                Ok(job_id) => {
                    self.sftp_panel.uploads_awaiting_listing.insert(job_id);
                }
                Err(e) => self.sftp_panel.error = Some(e),
            }
        }
        self.sftp_poll_jobs(cx);
        self.sftp_start_polling(cx);
        // No listing here on purpose. The upload has only just been handed to
        // the daemon, so a listing taken now catches the temporary name it
        // writes under; the one owed for it is taken when it settles.
    }

    pub(crate) fn sftp_cancel_job(&mut self, job_id: u64, cx: &mut Context<Self>) {
        self.sftp_panel.jobs = self.sftp_route().cancel(job_id);
        cx.notify();
    }

    pub(crate) fn sftp_toggle_history(&mut self, cx: &mut Context<Self>) {
        self.sftp_panel.show_history = !self.sftp_panel.show_history;
        cx.notify();
    }

    pub(crate) fn sftp_toggle_tray(&mut self, cx: &mut Context<Self>) {
        self.sftp_panel.tray_expanded = !self.sftp_panel.tray_expanded;
        cx.notify();
    }

    pub(crate) fn sftp_dismiss_tray(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<u64> = self.sftp_panel.jobs.iter().map(|j| j.job_id).collect();
        self.sftp_panel.dismissed_jobs.extend(ids);
        self.sftp_panel.show_history = false;
        cx.notify();
    }

    pub(crate) fn sftp_reveal_download(&self, local: String, cx: &mut Context<Self>) {
        let local = Path::new(&local);
        cx.reveal_path(&lyrel_ui_base::path_display::native_separators(local));
    }

    fn sftp_poll_jobs(&mut self, cx: &mut Context<Self>) {
        if self.sftp_panel.open_pane_id.is_some() {
            let jobs = self.sftp_route().transfer_list();
            self.sftp_apply_jobs(jobs, cx);
        }
    }

    /// Take a fresh job list, and list the directory again once the uploads
    /// that were running have stopped running.
    ///
    /// Nothing used to ask for that listing. An upload lands under
    /// `<name>.lyrel-upload-<hex>` and is renamed into place at the end, so the
    /// listing on screen was the one taken while the temporary name existed —
    /// and it stayed, so a finished upload read as a file with a hash glued to
    /// its name.
    ///
    /// A poll that failed is not a job list, so it settles nothing: the uploads
    /// still owe their listing, and asking for one now would only refresh from
    /// the same unreachable daemon.
    fn sftp_apply_jobs(
        &mut self,
        reply: Result<Vec<SftpJobProgress>, String>,
        cx: &mut Context<Self>,
    ) {
        let changed = match &reply {
            Ok(jobs) => self.sftp_panel.jobs != *jobs || self.sftp_panel.jobs_error.is_some(),
            Err(error) => self.sftp_panel.jobs_error.as_ref() != Some(error),
        };
        let previous = std::mem::take(&mut self.sftp_panel.jobs);
        let (jobs, failure) = apply_poll(previous, reply);
        let failed = failure.is_some();
        self.sftp_panel.jobs = jobs;
        self.sftp_panel.jobs_error = failure;
        if failed {
            if changed {
                cx.notify();
            }
            return;
        }
        let owed = &self.sftp_panel.uploads_awaiting_listing;
        let still_running = uploads_still_running(owed, &self.sftp_panel.jobs);
        let settled = still_running.len() != owed.len();
        self.sftp_panel.uploads_awaiting_listing = still_running;
        if changed {
            cx.notify();
        }
        if settled {
            self.sftp_refresh(cx);
        }
    }

    pub(crate) fn sftp_retire_revalidation(&mut self) {
        self.sftp_panel.refresh_gen = self.sftp_panel.refresh_gen.wrapping_add(1);
    }

    fn sftp_files_visible(&self, cx: &App) -> bool {
        self.right_panel_open(cx)
            && self.right_panel_tab == lyrel_core::core::config::RightPanelTab::Files
    }

    fn sftp_start_polling(&mut self, cx: &mut Context<Self>) {
        self.sftp_panel.poll_gen = self.sftp_panel.poll_gen.wrapping_add(1);
        let generation = self.sftp_panel.poll_gen;
        cx.spawn(async move |this, cx| {
            let mut directory_ticks = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let pane = this
                    .update(cx, |this, cx| {
                        if this.sftp_panel.poll_gen != generation {
                            return None;
                        }
                        if !this.right_panel_open(cx) {
                            this.sftp_panel.panel_was_closed = true;
                            this.sftp_close_browser(cx);
                            return None;
                        }
                        this.sftp_panel
                            .open_pane_id
                            .is_some()
                            .then(|| this.sftp_route())
                    })
                    .ok()
                    .flatten();
                let Some(route) = pane else { break };
                let jobs = cx
                    .background_spawn(async move { route.transfer_list() })
                    .await;
                let keep = this
                    .update(cx, |this, cx| {
                        if this.sftp_panel.poll_gen != generation {
                            return false;
                        }
                        this.sftp_apply_jobs(jobs, cx);
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                directory_ticks += 1;
                if directory_ticks < 4 {
                    continue;
                }
                directory_ticks = 0;
                let listing = this
                    .update(cx, |this, cx| {
                        if this.sftp_panel.poll_gen != generation || !this.sftp_files_visible(cx) {
                            return None;
                        }
                        this.sftp_panel
                            .revalidation_request()
                            .map(|request| (this.sftp_route(), request))
                    })
                    .ok()
                    .flatten();
                let Some((route, request)) = listing else {
                    continue;
                };
                // Await in this same loop: at most one quiet listing is in flight,
                // never a second permanent timer or a queue of directory requests.
                let (request, entries) = cx
                    .background_spawn(async move {
                        let entries = route.list(request.path());
                        (request, entries)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.sftp_files_visible(cx)
                        && this.sftp_panel.revalidation_is_current(&request)
                    {
                        if this.sftp_panel.apply_revalidation(&request, entries) {
                            cx.notify();
                        }
                        this.sftp_refresh_expanded(cx);
                    }
                });
            }
        })
        .detach();
    }

    pub(crate) fn render_panel_sftp(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let path_row = self.render_sftp_path_row(cx);
        let filter = div()
            .id("panel-sftp-filter")
            .child(self.panel_search(&self.sftp_panel.filter_input.clone(), cx))
            .on_key_down(
                cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                    if ev.keystroke.key == "escape" {
                        this.sftp_clear_filter(window, cx);
                    }
                }),
            );
        let form = self.render_sftp_edit_form(cx);
        let list = self.render_sftp_list(cx);

        v_flex()
            .id("panel-sftp")
            .flex_1()
            .min_h_0()
            .child(path_row)
            .child(filter)
            .children(form)
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "sftp-list-scrollbar",
                list,
                &self.sftp_panel.scroll,
            ))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.sftp_upload_paths(paths.paths().to_vec(), window, cx);
            }))
            .into_any_element()
    }

    fn sftp_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let history = self.sftp_panel.show_history;
        // The title bar's 24px chrome tile, the same one the Info tab puts its
        // cwd actions in. It used to be built by hand — a 32px tile forced to
        // 24 and then set `.xsmall()`, which overrode the 13px each icon below
        // asked for with the button size's own 12, so the glyph never was the
        // size the code claimed. `chrome_tile_sized` derives it from the tile
        // instead, which is what every other 24px tile in the panel does.
        let tile = |button: Button, selected: bool, cx: &mut Context<Self>| {
            crate::ui::window_chrome::chrome_tile_sized(
                button,
                TILE_SIZE_SM,
                TILE_GLYPH_SM,
                selected,
                cx,
            )
            .rounded_md()
        };

        h_flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .child(
                div().occlude().child(
                    tile(
                        Button::new("panel-sftp-refresh")
                            .icon(Icon::empty().path("icons/refresh.svg")),
                        false,
                        cx,
                    )
                    .tooltip(t(L10nKey::SftpTooltipRefresh))
                    .on_click(cx.listener(|this, _, _w, cx| this.sftp_refresh(cx))),
                ),
            )
            .child(
                div().occlude().child(
                    tile(
                        Button::new("panel-sftp-menu")
                            .icon(Icon::empty().path("icons/ellipsis.svg")),
                        false,
                        cx,
                    )
                    .tooltip(t(L10nKey::SftpTooltipMore))
                    .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, {
                        let app = cx.entity().downgrade();
                        move |menu, _window, _cx| {
                            let mut menu = menu.min_w(px(190.));
                            for (label, action) in [
                                (t(L10nKey::SftpMenuNewFolder), SftpMenuAction::NewFolder),
                                (t(L10nKey::SftpMenuNewFile), SftpMenuAction::NewFile),
                                (t(L10nKey::SftpMenuUploadFiles), SftpMenuAction::UploadFiles),
                                (
                                    t(L10nKey::SftpMenuUploadFolders),
                                    SftpMenuAction::UploadFolders,
                                ),
                                (t(L10nKey::SftpMenuGotoPath), SftpMenuAction::GotoPath),
                                (
                                    t(L10nKey::SftpMenuGotoShellCwd),
                                    SftpMenuAction::GotoShellCwd,
                                ),
                            ] {
                                menu = menu.item(PopupMenuItem::new(label).on_click({
                                    let app = app.clone();
                                    move |_, window, cx| {
                                        let _ = app.update(cx, |this, cx| {
                                            this.sftp_menu_action(action, window, cx)
                                        });
                                    }
                                }));
                            }
                            menu.separator().item(
                                PopupMenuItem::new(if history {
                                    t(L10nKey::SftpMenuHideTransferHistory)
                                } else {
                                    t(L10nKey::SftpMenuTransferHistory)
                                })
                                .on_click({
                                    let app = app.clone();
                                    move |_, window, cx| {
                                        let _ = app.update(cx, |this, cx| {
                                            this.sftp_menu_action(
                                                SftpMenuAction::ToggleHistory,
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                }),
                            )
                        }
                    }),
                ),
            )
            .into_any_element()
    }

    fn sftp_menu_action(
        &mut self,
        action: SftpMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SftpMenuAction::NewFolder => self.sftp_begin_new_folder(window, cx),
            SftpMenuAction::NewFile => self.sftp_begin_new_file(window, cx),
            SftpMenuAction::UploadFiles => self.sftp_pick_upload(false, None, window, cx),
            SftpMenuAction::UploadFolders => self.sftp_pick_upload(true, None, window, cx),
            // The menu dismisses after this handler and hands focus back to
            // its trigger; open the editor a beat later so it keeps the caret.
            SftpMenuAction::GotoPath => cx.defer_in(window, |this, window, cx| {
                this.sftp_begin_edit_path(window, cx)
            }),
            SftpMenuAction::GotoShellCwd => {
                if let Some(pane_id) = self.sftp_panel.open_pane_id
                    && let Some(cwd) = self.pane_shell_cwd(pane_id, window, cx)
                {
                    self.sftp_navigate(cwd, cx);
                }
            }
            SftpMenuAction::ToggleHistory => self.sftp_toggle_history(cx),
        }
    }

    /// The first row beneath the tool tabs. The breadcrumb scrolls in its own
    /// lane while Refresh and More stay fixed beside it; Go to Path and the
    /// double-click gesture swap the whole row for a full-width editor in the
    /// same slot, and the actions come back when editing ends.
    fn render_sftp_path_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(input) = self.sftp_panel.editing_path.clone() {
            return h_flex()
                .id("sftp-path-row")
                .map(|element| {
                    #[cfg(test)]
                    {
                        use gpui_kit::test::TestSupportExt;
                        element.test_support()
                    }
                    #[cfg(not(test))]
                    {
                        element
                    }
                })
                .items_center()
                .gap(px(2.))
                .h(rems(TAB_ROW_HEIGHT / 16.))
                .px(px(CONTENT_INSET))
                .child(
                    div()
                        .id("sftp-path-edit")
                        .map(|element| {
                            #[cfg(test)]
                            {
                                use gpui_kit::test::TestSupportExt;
                                element.test_support()
                            }
                            #[cfg(not(test))]
                            {
                                element
                            }
                        })
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&input).xsmall()),
                )
                .on_key_down(
                    cx.listener(|this, ev: &gpui_kit::KeyDownEvent, _window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.sftp_cancel_edit_path(cx);
                        }
                    }),
                )
                .into_any_element();
        }

        let foreground = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let cwd = self.sftp_panel.cwd.clone();
        let segments = breadcrumb_segments(&cwd);
        // The lane's children alternate segment and separator, so the current
        // directory — always the last segment — sits at `2 * (len - 1)`.
        // Navigation lands asynchronously, so the reveal keys off the cwd on
        // screen rather than the request that produced it; the pending reveal
        // applies at the next prepaint, against the fresh children.
        let tail_ix = (segments.len() - 1) * 2;
        let lane_width = self.sftp_panel.path_scroll.bounds().size.width;
        let reveal = self.sftp_panel.revealed_cwd.as_deref() != Some(cwd.as_str())
            || self.sftp_panel.path_lane_width != Some(lane_width);
        if reveal {
            self.sftp_panel.path_scroll.scroll_to_item(tail_ix);
            self.sftp_panel.revealed_cwd = Some(cwd);
            self.sftp_panel.path_lane_width = Some(lane_width);
        }

        let mut lane = h_flex()
            .id("sftp-breadcrumb")
            .on_double_click(
                cx.listener(|this, _, window, cx| this.sftp_begin_edit_path(window, cx)),
            )
            .map(|element| {
                #[cfg(test)]
                {
                    use gpui_kit::test::TestSupportExt;
                    element.test_support()
                }
                #[cfg(not(test))]
                {
                    element
                }
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .gap_0p5()
            // The lane starts where the rows below start: `CONTENT_INSET`
            // plus a row's own inset, the panel's text column.
            .pl(px(ROW_INSET))
            .overflow_x_scroll()
            .track_scroll(&self.sftp_panel.path_scroll);
        let last = segments.len().saturating_sub(1);
        for (i, (label, path)) in segments.into_iter().enumerate() {
            if i > 0 {
                lane = lane.child(div().flex_none().text_xs().text_color(muted).child("›"));
            }
            let is_current = i == last;
            let label = if i == 0 { "/".to_string() } else { label };
            let weight = if i == 0 || is_current {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            };
            let color = if is_current { foreground } else { muted };
            let seg_id = SharedString::from(format!("sftp-crumb-{path}"));
            lane = lane.child(
                div()
                    .id(seg_id)
                    .test_support()
                    .flex_none()
                    .text_xs()
                    .font_weight(weight)
                    .text_color(color)
                    .cursor_pointer()
                    .hover(|s| s.text_color(foreground).underline())
                    .child(label)
                    .on_click(
                        cx.listener(move |this, _, _w, cx| this.sftp_navigate(path.clone(), cx)),
                    ),
            );
        }

        h_flex()
            .id("sftp-path-row")
            .map(|element| {
                #[cfg(test)]
                {
                    use gpui_kit::test::TestSupportExt;
                    element.test_support()
                }
                #[cfg(not(test))]
                {
                    element
                }
            })
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(rems(TAB_ROW_HEIGHT / 16.))
            .pl(rems(CONTENT_INSET / 16.))
            .pr(rems(tile_trailing_inset() / 16.))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(lane)
                    .child(gpui_kit::base::ScrollableMask::vertical_wheel(
                        &self.sftp_panel.path_scroll,
                    )),
            )
            .child(self.sftp_controls(cx))
            .into_any_element()
    }

    fn render_sftp_edit_form(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let well = cx.theme().muted;
        let foreground = cx.theme().foreground;
        let surface: gpui_kit::Hsla =
            gpui_kit::rgb(cx.global::<lyrel_ui_base::presets::Surfaces>().sidebar.base).into();
        let (title, input): (String, _) = match self.sftp_panel.editing.as_ref()? {
            SftpEdit::NewFolder(input) => (t(L10nKey::SftpEditNewFolder).to_string(), input),
            SftpEdit::NewFile(input) => (t(L10nKey::SftpEditNewFile).to_string(), input),
            SftpEdit::Rename { input, .. } => (t(L10nKey::SftpEditRename).to_string(), input),
            SftpEdit::Chmod {
                readable, input, ..
            } => (
                t_fmt(L10nKey::SftpEditPermissions, &[("mode", readable)]),
                input,
            ),
        };
        // An empty box names nothing to create, rename to, or set. Committing
        // one returned in silence, so OK read as broken rather than as not yet
        // applicable — the same thing the worktree prompt's Create used to do.
        let can_commit = !input.read(cx).value().trim().is_empty();
        Some(
            v_flex()
                .id("panel-sftp-edit")
                .gap(px(6.))
                // Where a row's fill would be, its text on the row's text
                // column.
                .mx(px(CONTENT_INSET))
                .mb(px(4.))
                .p(px(ROW_INSET))
                // A borderless faint well, the file tree's search shape, not
                // an outlined card: it is part of the list, not over it.
                .bg(well)
                .rounded(px(7.))
                // Escape backs out of the form, the way it backs out of the
                // path editor above it and every sheet the app puts up.
                .on_key_down(
                    cx.listener(|this, ev: &gpui_kit::KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            this.sftp_cancel_edit(window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .text_size(rems(HEADING))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .child(title),
                )
                .child(Input::new(input).xsmall())
                .child(
                    h_flex()
                        .gap(px(4.))
                        .justify_end()
                        .child(
                            Button::new("sftp-edit-cancel")
                                .label(t(L10nKey::Cancel))
                                .ghost()
                                .xsmall()
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.sftp_cancel_edit(w, cx)),
                                ),
                        )
                        .child(
                            Button::new("sftp-edit-ok")
                                .label(t(L10nKey::Ok))
                                .xsmall()
                                .custom(crate::ui::theme::inverted_button(surface, cx))
                                .disabled(!can_commit)
                                .on_click(
                                    cx.listener(|this, _, w, cx| this.sftp_commit_edit(w, cx)),
                                ),
                        ),
                ),
        )
    }

    fn render_sftp_list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let container = div()
            .id("sftp-list")
            .track_focus(&self.sftp_panel.focus_handle)
            .on_key_down(cx.listener(|this, ev, window, cx| {
                this.sftp_selection_key(ev, window, cx);
            }))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.sftp_panel.scroll)
            .px(px(CONTENT_INSET))
            .pb(px(4.));

        let note = |text: gpui_kit::SharedString, color| {
            div()
                .px(px(ROW_INSET))
                .py(px(4.))
                .text_size(rems(TEXT))
                .text_color(color)
                .child(text)
        };

        if let Some(err) = &self.sftp_panel.error {
            return container.child(note(err.clone().into(), danger));
        }

        let filter = self.sftp_panel.filter_input.read(cx).value().to_string();
        let entries = self.sftp_panel.visible_rows(&filter);

        let show_go_up = self.sftp_panel.cwd != "/" && filter.trim().is_empty();

        if entries.is_empty() && !show_go_up {
            // A filter that matched nothing is not an empty directory, and
            // saying so about a machine you cannot see is worse than saying
            // nothing. The local file tree already draws this distinction.
            let text: gpui_kit::SharedString = if self.sftp_panel.loading {
                t(L10nKey::SftpLoading).into()
            } else if !filter.trim().is_empty() {
                t_fmt(L10nKey::SettingsNothingMatches, &[("query", filter.trim())]).into()
            } else {
                t(L10nKey::SftpEmptyDirectory).into()
            };
            return container.child(note(text, muted));
        }

        let mut list = v_flex().gap(px(1.)).py(px(2.));
        if show_go_up {
            list = list.child(self.render_sftp_go_up_row(cx));
        }
        for (path, entry, depth) in entries {
            list = list.child(self.render_sftp_row(&path, entry, depth, cx));
            if self.sftp_panel.expanded.contains(&path) {
                let status = match self.sftp_panel.children.get(&path) {
                    None => Some((t(L10nKey::SftpLoading).to_string(), muted)),
                    Some(Err(error)) => Some((error.clone(), danger)),
                    Some(Ok(children)) if children.is_empty() => {
                        Some((t(L10nKey::SftpEmptyDirectory).to_string(), muted))
                    }
                    _ => None,
                };
                if let Some((text, color)) = status {
                    list = list.child(note(text.into(), color).pl(rems((depth + 1) as f32)));
                }
            }
        }
        container.child(list)
    }

    fn render_sftp_go_up_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (name_ink, muted) = (theme.sidebar_foreground, theme.muted_foreground);
        let sf = cx.global::<lyrel_ui_base::presets::Surfaces>().popover;
        h_flex()
            .id("sftp-go-up")
            .items_center()
            .gap(px(SFTP_ROW_GAP))
            .h(px(SFTP_ROW_H))
            .px(px(ROW_INSET))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .hover(|s| s.bg(gpui_kit::rgb(sf.hover)))
            .child(
                Icon::new(IconName::FolderOpen)
                    .size(px(ROW_GLYPH))
                    .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(TEXT))
                    .text_color(name_ink)
                    .child(".."),
            )
            .on_click(cx.listener(|this, _, _w, cx| this.sftp_up(cx)))
            .into_any_element()
    }

    fn render_sftp_row(
        &self,
        path: &str,
        entry: &SftpEntry,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The file tree's row: every glyph in caption ink, the name in the
        // rail's title ink, the size a tabular caption at the trailing end.
        let name_ink = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let list_hover = gpui_kit::rgb(
            cx.global::<lyrel_ui_base::presets::Surfaces>()
                .popover
                .hover,
        );
        let selected = self.sftp_panel.selected.contains(path);
        let expanded = self.sftp_panel.expanded.contains(path);
        let selected_fill = gpui_kit::rgb(
            cx.global::<lyrel_ui_base::presets::Surfaces>()
                .popover
                .selected,
        );
        let entry = tree::SftpTarget {
            path: path.to_owned(),
            entry: entry.clone(),
        };
        let dir_like = is_dir_like(&entry);
        let icon = if dir_like {
            IconName::Folder
        } else {
            IconName::File
        };
        let is_symlink = matches!(entry.kind, SftpEntryKind::Symlink);
        let size = if dir_like {
            String::new()
        } else {
            human_size(entry.size)
        };
        let name_label = if is_symlink {
            format!("{} →", entry.name)
        } else {
            entry.name.clone()
        };
        let row_id = SharedString::from(format!("sftp-row-{path}"));

        let open_entry = entry.clone();
        let menu_entry = entry.clone();
        let select_entry = entry.clone();
        let context_entry = entry.clone();
        let drag_host = self
            .sftp_editor_host(cx)
            .map(|h| h.id())
            .unwrap_or_else(|| self.spawn_host(cx));
        let drag_path = PathBuf::from(&entry.path);
        let drag_name = entry.name.clone();
        let drop_dir = entry.path.clone();
        let menu_parent = remote_parent(path);
        let app = cx.entity().downgrade();

        h_flex()
            .id(row_id)
            .map(|element| {
                #[cfg(test)]
                {
                    use gpui_kit::test::TestSupportExt;
                    element.test_support()
                }
                #[cfg(not(test))]
                {
                    element
                }
            })
            .role(gpui_kit::Role::TreeItem)
            .aria_label(SharedString::from(entry.name.clone()))
            .when(dir_like, |row| row.aria_expanded(expanded))
            .aria_selected(selected)
            .items_center()
            .gap(px(SFTP_ROW_GAP))
            .h(px(SFTP_ROW_H))
            .px(px(ROW_INSET))
            .pl(rems((ROW_INSET + depth as f32 * 16.) / 16.))
            .rounded(ROW_FILL_RADIUS)
            .cursor_pointer()
            .when(selected, |row| row.bg(selected_fill))
            .when(!selected, |row| row.hover(move |s| s.bg(list_hover)))
            // Single click, the same gesture the local file tree answers —
            // this panel used to demand a double click because its open
            // action was a download, and that caution outlived the download.
            .on_mouse_down(
                gpui_kit::MouseButton::Left,
                cx.listener(move |this, ev: &gpui_kit::MouseDownEvent, window, cx| {
                    this.sftp_select_entry(&select_entry, ev.modifiers, window, cx);
                    if !selection::primary(ev.modifiers) && !ev.modifiers.shift {
                        this.sftp_open_entry(open_entry.clone(), window, cx);
                    }
                }),
            )
            .on_mouse_down(
                gpui_kit::MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.sftp_panel.focus_handle.focus(window, cx);
                    if !this.sftp_panel.selected.contains(&context_entry.path) {
                        this.sftp_panel.selected.clear();
                        this.sftp_panel.selected.insert(context_entry.path.clone());
                        this.sftp_panel.selection_anchor = Some(context_entry.path.clone());
                    }
                    cx.notify();
                }),
            )
            .on_drag(
                lyrel_ui_base::file_drag::RemotePathDrag {
                    host: drag_host,
                    path: drag_path,
                    is_dir: dir_like,
                },
                move |_, _, _, cx| {
                    let name = drag_name.clone();
                    cx.new(|_| SftpDragGhost { name })
                },
            )
            .when(dir_like, |row| {
                row.drag_over::<ExternalPaths>(|s, _, _, cx| {
                    s.bg(cx.theme().drag_border.opacity(0.14))
                })
                .on_drop(cx.listener(
                    move |this, paths: &ExternalPaths, window, cx| {
                        cx.stop_propagation();
                        this.sftp_upload_paths_to(
                            paths.paths().to_vec(),
                            drop_dir.clone(),
                            window,
                            cx,
                        );
                    },
                ))
            })
            .child(
                div()
                    .w(rems(TRAY_CHEVRON / 16.))
                    .flex_none()
                    .when(dir_like, |slot| {
                        slot.child(
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(rems(TRAY_CHEVRON / 16.))
                            .text_color(muted),
                        )
                    }),
            )
            .child(Icon::new(icon).size(px(ROW_GLYPH)).text_color(muted))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(rems(TEXT))
                    .text_color(name_ink)
                    .truncate()
                    .child(name_label),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(rems(META))
                    .font_features(crate::ui::theme::tabular_figures())
                    .text_color(muted)
                    .child(size),
            )
            .context_menu(move |menu, _window, cx| {
                let paste_into = if dir_like {
                    menu_entry.path.clone()
                } else {
                    menu_parent.clone()
                };
                Self::sftp_row_context_menu(
                    menu,
                    SftpRowMenuContext {
                        entry: &menu_entry,
                        dir_like,
                        is_symlink,
                        app: &app,
                        paste_into,
                        can_paste: crate::ui::file_tree::FileTree::can_paste(cx),
                    },
                )
            })
            .into_any_element()
    }

    fn sftp_row_context_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        ctx: SftpRowMenuContext,
    ) -> gpui_kit::component::menu::PopupMenu {
        let SftpRowMenuContext {
            entry,
            dir_like,
            is_symlink,
            app,
            paste_into,
            can_paste,
        } = ctx;
        let paste_destination = paste_into.clone();
        let mut menu = menu
            .min_w(px(180.))
            .item(PopupMenuItem::new(t(L10nKey::AppMenuCopy)).on_click({
                let app = app.clone();
                move |_, _, cx| {
                    let _ = app.update(cx, |app, cx| app.sftp_copy_selection(cx));
                }
            }))
            .item(
                PopupMenuItem::new(t(L10nKey::AppMenuPaste))
                    .disabled(!can_paste)
                    .on_click({
                        let app = app.clone();
                        move |_, window, cx| {
                            let _ = app.update(cx, |app, cx| {
                                app.sftp_paste_selection(
                                    Some(paste_destination.clone()),
                                    window,
                                    cx,
                                )
                            });
                        }
                    }),
            )
            .separator();

        let primary_label = if dir_like {
            t(L10nKey::SftpContextOpen)
        } else {
            t(L10nKey::SftpContextEdit)
        };
        menu = menu.item(PopupMenuItem::new(primary_label).on_click({
            let app = app.clone();
            let entry = entry.clone();
            move |_, window, cx| {
                let entry = entry.clone();
                let _ = app.update(cx, |this, cx| this.sftp_open_entry(entry, window, cx));
            }
        }));
        if dir_like {
            let dir_path = PathBuf::from(&entry.path);
            menu = menu
                .item(
                    PopupMenuItem::new(t(L10nKey::FileTreeContextCdHere)).on_click({
                        let app = app.clone();
                        let dir = dir_path.clone();
                        move |_, window, cx| {
                            let _ = app.update(cx, |this, cx| this.file_tree_cd(&dir, window, cx));
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t(L10nKey::FileTreeContextPinAsGroup)).on_click({
                        let app = app.clone();
                        let dir = dir_path;
                        move |_, _window, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.pin_folder(dir.clone(), cx);
                            });
                        }
                    }),
                );
            for (label, directories) in [
                (L10nKey::SftpMenuUploadFiles, false),
                (L10nKey::SftpMenuUploadFolders, true),
            ] {
                let app = app.clone();
                let destination = paste_into.clone();
                menu = menu.item(PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
                    let _ = app.update(cx, |app, cx| {
                        app.sftp_pick_upload(directories, Some(destination.clone()), window, cx);
                    });
                }));
            }
        }
        {
            let entry_path = PathBuf::from(&entry.path);
            menu = menu
                .item(
                    PopupMenuItem::new(t(L10nKey::FileTreeContextInsertPath)).on_click({
                        let app = app.clone();
                        let path = entry_path.clone();
                        move |_, window, cx| {
                            let _ = app.update(cx, |this, cx| {
                                this.file_tree_insert_path(&path, window, cx)
                            });
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t(L10nKey::FileTreeContextAttachAgent)).on_click({
                        let app = app.clone();
                        let path = entry_path;
                        move |_, _window, cx| {
                            let _ =
                                app.update(cx, |this, cx| this.attach_path_to_agent(&path, "", cx));
                        }
                    }),
                );
        }

        // Editing is the double-click now, but a copy in ~/Downloads is still
        // a thing people come to this menu for. Folders recurse — the daemon
        // walks them over the same transfer channel a file rides on.
        menu = menu.item(PopupMenuItem::new(t(L10nKey::Download)).on_click({
            let app = app.clone();
            let entry = entry.clone();
            move |_, _window, cx| {
                let entry = entry.clone();
                let _ = app.update(cx, |this, cx| this.sftp_download_entry(entry, cx));
            }
        }));

        if is_symlink {
            menu = menu.item(
                PopupMenuItem::new(t(L10nKey::SftpContextFollowSymlink)).on_click({
                    let app = app.clone();
                    let entry = entry.clone();
                    move |_, _window, cx| {
                        let entry = entry.clone();
                        let _ = app.update(cx, |this, cx| this.sftp_follow_symlink(entry, cx));
                    }
                }),
            );
        }

        menu = menu
            .item(PopupMenuItem::new(t(L10nKey::SftpContextRename)).on_click({
                let app = app.clone();
                let name = entry.path.clone();
                move |_, window, cx| {
                    let name = name.clone();
                    let _ = app.update(cx, |this, cx| this.sftp_begin_rename(name, window, cx));
                }
            }))
            .item(PopupMenuItem::new(t(L10nKey::SftpContextChmod)).on_click({
                let app = app.clone();
                let entry = entry.clone();
                move |_, window, cx| {
                    let entry = entry.clone();
                    let _ = app.update(cx, |this, cx| this.sftp_begin_chmod(entry, window, cx));
                }
            }))
            .separator();

        menu.item(PopupMenuItem::new(t(L10nKey::Delete)).danger().on_click({
            let app = app.clone();
            let entry = entry.clone();
            move |_, window, cx| {
                let entry = entry.clone();
                let _ = app.update(cx, |this, cx| this.sftp_delete_entry(entry, window, cx));
            }
        }))
    }

    pub(crate) fn sftp_transfers_footer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.sftp_panel.open_pane_id?;
        let history = self.sftp_panel.show_history;
        let jobs: Vec<&SftpJobProgress> = self
            .sftp_panel
            .jobs
            .iter()
            .filter(|j| history || !self.sftp_panel.dismissed_jobs.contains(&j.job_id))
            .collect();
        // A poll that failed is worth a tray of its own. Without one the whole
        // footer vanishes at the moment the panel stops being able to say
        // anything about the transfers, which reads as "they are all finished".
        let jobs_error = self.sftp_panel.jobs_error.as_ref();
        if jobs.is_empty() && !history && jobs_error.is_none() {
            return None;
        }

        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        // Progress in v4 is ink on a faint track, not the accent: the bar is a
        // reading, and blue is kept for the things you can press.
        let (ink, track) = (cx.theme().foreground, cx.theme().muted);
        let divider = cx.theme().sidebar_border;
        let hover = gpui_kit::rgb(
            cx.global::<lyrel_ui_base::presets::Surfaces>()
                .sidebar
                .hover,
        );
        let expanded = self.sftp_panel.tray_expanded || history;

        let running = jobs
            .iter()
            .filter(|j| matches!(j.state, SftpJobState::Running))
            .count();
        let (done, total): (u64, u64) = jobs
            .iter()
            .filter(|j| matches!(j.state, SftpJobState::Running))
            .fold((0, 0), |(d, t), j| (d + j.bytes_done, t + j.bytes_total));
        let failed = jobs
            .iter()
            .filter(|j| matches!(j.state, SftpJobState::Error))
            .count();
        let pct = if total > 0 {
            ((done as f64 / total as f64) * 100.0).min(100.0)
        } else {
            0.0
        };
        // The failed poll outranks the counts, because the counts are only as
        // fresh as the last poll that got through and the summary is the one
        // line a collapsed tray gets to say.
        let summary = if let Some(e) = jobs_error {
            t_fmt(L10nKey::SftpTransferListFailed, &[("error", e)])
        } else if running > 0 {
            t_fmt(
                L10nKey::SftpTransferSummaryRunning,
                &[
                    ("count", &running.to_string()),
                    ("pct", &format!("{pct:.0}")),
                ],
            )
        } else if failed > 0 {
            t_fmt(
                L10nKey::SftpTransferSummaryFailed,
                &[("count", &failed.to_string())],
            )
        } else {
            t(L10nKey::SftpTransferSummaryIdle).to_string()
        };
        let summary_color = if jobs_error.is_some() || (running == 0 && failed > 0) {
            danger
        } else {
            muted
        };

        let head = h_flex()
            .id("sftp-transfers-summary")
            .items_center()
            .gap(px(6.))
            // The disclosure hangs in the gutter so the summary's text starts
            // on the panel's text column, the way a tree row's chevron does.
            .pl(px(TEXT_INSET - TRAY_CHEVRON - 6.))
            .pr(px(CONTENT_INSET))
            .h(px(28.))
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(cx.listener(|this, _, _w, cx| this.sftp_toggle_tray(cx)))
            .child(
                Icon::new(match expanded {
                    true => IconName::ChevronDown,
                    false => IconName::ChevronRight,
                })
                .size(px(TRAY_CHEVRON))
                .text_color(muted),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(rems(META))
                    .font_features(crate::ui::theme::tabular_figures())
                    .text_color(summary_color)
                    .child(summary),
            )
            .child(
                div()
                    .flex_none()
                    .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        crate::ui::window_chrome::chrome_tile(
                            Button::new("sftp-tray-close")
                                .icon(IconName::Close)
                                .xsmall(),
                            false,
                            cx,
                        )
                        .w(px(crate::ui::tab_strip::MIN_TARGET))
                        .h(px(crate::ui::tab_strip::MIN_TARGET))
                        .rounded(px(crate::ui::tab_strip::RAIL_TILE_RADIUS))
                        .tooltip(t(L10nKey::Dismiss))
                        .on_click(cx.listener(|this, _, _w, cx| this.sftp_dismiss_tray(cx))),
                    ),
            );

        let underline = div().h(px(2.)).w_full().bg(track).child(
            div()
                .h_full()
                .w(gpui_kit::relative((pct / 100.0) as f32))
                .bg(if failed > 0 { danger } else { ink }),
        );

        let body = expanded.then(|| {
            let inner: Div = if jobs.is_empty() {
                // The summary above says the same thing when a poll failed, but
                // it is a single truncated line; this one wraps, so it is where
                // the reason is actually readable.
                let (text, color): (gpui_kit::SharedString, _) = match jobs_error {
                    Some(e) => (
                        t_fmt(L10nKey::SftpTransferListFailed, &[("error", e)]).into(),
                        danger,
                    ),
                    None => (t(L10nKey::SftpNoTransfers).into(), muted),
                };
                v_flex().child(
                    div()
                        .px(px(TEXT_INSET))
                        .py(px(3.))
                        .text_size(rems(META))
                        .text_color(color)
                        .child(text),
                )
            } else {
                let mut list = v_flex().px(px(TEXT_INSET)).pb(px(8.)).gap(px(8.));
                for job in jobs {
                    list = list.child(self.render_sftp_job(job, cx));
                }
                list
            };
            // The list caps at 200px and scrolls past it; it was the last
            // scroll area in the app with nothing to say so. This wrapper only
            // overlays the bar, so the box keeps the height it already had.
            lyrel_ui_base::scrollbar::over_vertical_scroll(
                "sftp-transfers-scrollbar",
                div()
                    .id("sftp-transfers-list")
                    .max_h(px(200.))
                    .overflow_y_scroll()
                    .track_scroll(&self.sftp_panel.transfers_scroll)
                    .child(inner),
                &self.sftp_panel.transfers_scroll,
            )
        });

        Some(
            // No fill: the tray is a child of the right panel, which already
            // paints `workspace_surface_color`. Painting it again stacked a
            // second src-over pass of the same translucent surface and left a
            // visibly darker band with a hard seam under a backdrop material.
            v_flex()
                .flex_none()
                .border_t_1()
                .border_color(divider)
                .child(head)
                .when(running > 0 && !expanded, |this| this.child(underline))
                .children(body)
                .into_any_element(),
        )
    }

    fn render_sftp_job(&self, job: &SftpJobProgress, cx: &mut Context<Self>) -> Div {
        let foreground = cx.theme().foreground;
        let track = cx.theme().muted;
        let danger = cx.theme().danger;
        let success = cx.theme().success;
        let muted = cx.theme().muted_foreground;
        let arrow = match job.kind {
            SftpTransferKind::Upload => "↑",
            SftpTransferKind::Download => "↓",
        };
        let name = remote_basename(&job.remote);
        let pct = if job.bytes_total > 0 {
            ((job.bytes_done as f64 / job.bytes_total as f64) * 100.0).min(100.0)
        } else {
            0.0
        };
        let status = match job.state {
            SftpJobState::Running => t_fmt(
                L10nKey::SftpTransferProgress,
                &[
                    ("done", &human_size(job.bytes_done)),
                    ("total", &human_size(job.bytes_total)),
                    ("pct", &format!("{pct:.0}")),
                ],
            ),
            SftpJobState::Done => t(L10nKey::SftpTransferDone).to_string(),
            SftpJobState::Cancelled => t(L10nKey::SftpTransferCancelled).to_string(),
            SftpJobState::Error => job
                .error
                .clone()
                .unwrap_or_else(|| t(L10nKey::SftpTransferError).to_string()),
        };
        let status_color = match job.state {
            SftpJobState::Error => danger,
            SftpJobState::Done => success,
            _ => muted,
        };
        // The tray's own bar: body ink on the faint track, red once it fails.
        let bar_color = if matches!(job.state, SftpJobState::Error) {
            danger
        } else {
            foreground
        };
        let job_id = job.job_id;
        let running = matches!(job.state, SftpJobState::Running);
        let done_download = matches!(job.state, SftpJobState::Done)
            && matches!(job.kind, SftpTransferKind::Download)
            && !job.local.is_empty();
        let local = job.local.clone();

        v_flex()
            .gap_0p5()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(rems(META))
                            .text_color(foreground)
                            .truncate()
                            .child(format!("{arrow} {name}")),
                    )
                    .when(done_download, |this| {
                        this.child(
                            crate::ui::tab_strip::hit_target(
                                Button::new(("sftp-reveal-job", job_id as usize))
                                    .icon(IconName::FolderOpen)
                                    .xsmall()
                                    .ghost(),
                            )
                            .tooltip(crate::ui::right_panel::reveal_label())
                            .on_click(cx.listener(
                                move |this, _, _w, cx| this.sftp_reveal_download(local.clone(), cx),
                            )),
                        )
                    })
                    .when(running, |this| {
                        this.child(
                            crate::ui::tab_strip::hit_target(
                                Button::new(("sftp-cancel-job", job_id as usize))
                                    .icon(IconName::Close)
                                    .xsmall()
                                    .ghost(),
                            )
                            .tooltip(t(L10nKey::Cancel))
                            .on_click(
                                cx.listener(move |this, _, _w, cx| {
                                    this.sftp_cancel_job(job_id, cx)
                                }),
                            ),
                        )
                    }),
            )
            .child(
                div().h(px(3.)).w_full().rounded_full().bg(track).child(
                    div()
                        .h_full()
                        .w(gpui_kit::relative((pct / 100.0) as f32))
                        .rounded_full()
                        .bg(bar_color),
                ),
            )
            .child(
                div()
                    .text_size(rems(META))
                    .font_features(crate::ui::theme::tabular_figures())
                    .text_color(status_color)
                    .child(status),
            )
    }
}

/// Where the browser starts when it opens on a pane.
///
/// Opening the panel afresh is a request to see where the shell is now, so the
/// shell's directory wins over wherever the browser was left last time. When
/// the browser instead follows a pane switch with the panel still open, the
/// user never left it, so the directory they were browsing there comes back.
/// Either falls back to the other; `None` means neither is known and the
/// caller goes to the login directory.
fn sftp_start_dir(
    fresh_open: bool,
    shell_cwd: Option<String>,
    remembered: Option<String>,
) -> Option<String> {
    if fresh_open {
        shell_cwd.or(remembered)
    } else {
        remembered.or(shell_cwd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_open_starts_at_the_shell_directory() {
        let shell = Some("/srv/app".to_string());
        let last = Some("/var/log".to_string());
        assert_eq!(
            sftp_start_dir(true, shell.clone(), last.clone()).as_deref(),
            Some("/srv/app")
        );
        assert_eq!(
            sftp_start_dir(true, None, last.clone()).as_deref(),
            Some("/var/log"),
            "no shell cwd (no shell integration) falls back to the last browsed"
        );
        assert_eq!(sftp_start_dir(true, None, None), None);
    }

    #[test]
    fn a_pane_switch_returns_to_the_directory_browsed_there() {
        let shell = Some("/srv/app".to_string());
        let last = Some("/var/log".to_string());
        assert_eq!(
            sftp_start_dir(false, shell.clone(), last).as_deref(),
            Some("/var/log")
        );
        assert_eq!(
            sftp_start_dir(false, shell, None).as_deref(),
            Some("/srv/app"),
            "a pane never browsed starts at its shell directory"
        );
    }

    fn upload(job_id: u64, state: SftpJobState) -> SftpJobProgress {
        SftpJobProgress {
            job_id,
            pane_id: 1,
            kind: SftpTransferKind::Upload,
            state,
            current: String::new(),
            bytes_done: 0,
            bytes_total: 0,
            error: None,
            local: "/here/note.txt".into(),
            remote: "/there/note.txt".into(),
        }
    }

    #[test]
    fn an_upload_owes_a_listing_until_it_stops_running() {
        let owed = HashSet::from([7]);
        let running = uploads_still_running(&owed, &[upload(7, SftpJobState::Running)]);
        assert_eq!(
            running, owed,
            "a listing taken now shows the temporary name"
        );

        for done in [
            SftpJobState::Done,
            SftpJobState::Error,
            SftpJobState::Cancelled,
        ] {
            let running = uploads_still_running(&owed, &[upload(7, done)]);
            assert!(running.is_empty(), "{done:?} still owes the listing");
        }
    }

    #[test]
    fn a_job_that_falls_off_the_list_is_not_waited_on_forever() {
        let owed = HashSet::from([7]);
        assert!(uploads_still_running(&owed, &[]).is_empty());
    }

    #[test]
    fn one_upload_finishing_does_not_settle_the_one_beside_it() {
        let owed = HashSet::from([7, 8]);
        let running = uploads_still_running(
            &owed,
            &[
                upload(7, SftpJobState::Done),
                upload(8, SftpJobState::Running),
            ],
        );
        assert_eq!(running, HashSet::from([8]));
    }

    #[test]
    fn a_failed_poll_keeps_the_transfers_it_cannot_see() {
        let previous = vec![upload(7, SftpJobState::Running)];
        let (jobs, failure) = apply_poll(previous.clone(), Err("broken pipe".into()));
        assert_eq!(jobs.len(), 1, "the last list anyone saw is still the truth");
        assert_eq!(jobs[0].job_id, 7);
        assert_eq!(failure.as_deref(), Some("broken pipe"));

        // And the upload is still owed its listing, so nothing settles behind
        // a link that has gone quiet.
        assert_eq!(
            uploads_still_running(&HashSet::from([7]), &jobs),
            HashSet::from([7])
        );
    }

    #[test]
    fn a_poll_that_got_through_replaces_the_list_and_clears_the_failure() {
        let previous = vec![upload(7, SftpJobState::Running)];
        let (jobs, failure) = apply_poll(previous, Ok(vec![upload(8, SftpJobState::Done)]));
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].job_id, 8);
        assert!(failure.is_none());

        // An empty reply from a daemon that answered really is an empty list.
        let (jobs, failure) = apply_poll(jobs, Ok(Vec::new()));
        assert!(jobs.is_empty());
        assert!(failure.is_none());
    }

    #[test]
    fn a_second_download_is_numbered_rather_than_written_over_the_first() {
        let dir = tempfile::tempdir().expect("tempdir");
        let d = dir.path();
        let free = HashSet::new();

        // Nothing there: the plain name.
        assert_eq!(
            free_local_path(d, "notes.txt", &free, false),
            Some(d.join("notes.txt"))
        );

        std::fs::write(d.join("notes.txt"), b"first").expect("write");
        assert_eq!(
            free_local_path(d, "notes.txt", &free, false),
            Some(d.join("notes (2).txt"))
        );
        std::fs::write(d.join("notes (2).txt"), b"second").expect("write");
        assert_eq!(
            free_local_path(d, "notes.txt", &free, false),
            Some(d.join("notes (3).txt"))
        );

        // Extensionless and dotfiles keep their shape.
        std::fs::write(d.join("Makefile"), b"x").expect("write");
        assert_eq!(
            free_local_path(d, "Makefile", &free, false),
            Some(d.join("Makefile (2)"))
        );
        std::fs::write(d.join(".env"), b"x").expect("write");
        assert_eq!(
            free_local_path(d, ".env", &free, false),
            Some(d.join(".env (2)"))
        );

        // A dotted folder name keeps its whole stem — `docs.v2` is not a file
        // extension.
        std::fs::create_dir(d.join("docs.v2")).expect("mkdir");
        assert_eq!(
            free_local_path(d, "docs.v2", &free, true),
            Some(d.join("docs.v2 (2)"))
        );

        // And the first file is still the first file.
        assert_eq!(
            std::fs::read(d.join("notes.txt")).expect("read"),
            b"first".to_vec()
        );
    }

    #[test]
    fn a_download_still_in_flight_holds_its_name_before_the_file_exists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let d = dir.path();

        // The first download has been handed a name but has written nothing
        // yet, so `exists()` cannot see it. A second one must not take it.
        let claimed: HashSet<PathBuf> = [d.join("notes.txt")].into_iter().collect();
        assert_eq!(
            free_local_path(d, "notes.txt", &claimed, false),
            Some(d.join("notes (2).txt"))
        );
    }

    #[test]
    fn every_name_taken_reports_rather_than_overwriting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let d = dir.path();
        let mut claimed: HashSet<PathBuf> = HashSet::new();
        claimed.insert(d.join("notes.txt"));
        for n in 2..1000u32 {
            claimed.insert(d.join(format!("notes ({n}).txt")));
        }
        assert_eq!(free_local_path(d, "notes.txt", &claimed, false), None);
    }

    #[test]
    fn the_overwrite_question_counts_correctly_in_every_locale() {
        use lyrel_ui_base::i18n::{L10nKey, t_plural};
        for locale in ["en", "zh-CN"] {
            lyrel_ui_base::i18n::set_locale(locale);
            for n in [1usize, 2, 7] {
                let body = t_plural(L10nKey::SftpReplaceBody, n, &[("names", "a.txt")]);
                assert!(body.contains("a.txt"), "{locale}/{n}: {body}");
                assert!(!body.contains("{names}"), "{locale}/{n}: {body}");
            }
        }
        lyrel_ui_base::i18n::set_locale("en");
    }

    fn entry(name: &str, kind: SftpEntryKind, target_is_dir: bool) -> SftpEntry {
        SftpEntry {
            name: name.to_string(),
            kind,
            size: 0,
            mtime: 0,
            permissions: 0,
            target_is_dir,
        }
    }

    #[test]
    fn breadcrumb_segments_splits_absolute_paths() {
        assert_eq!(breadcrumb_segments("/"), vec![("/".into(), "/".into())]);
        assert_eq!(
            breadcrumb_segments("/home/deploy"),
            vec![
                ("/".to_string(), "/".to_string()),
                ("home".to_string(), "/home".to_string()),
                ("deploy".to_string(), "/home/deploy".to_string()),
            ]
        );
        assert_eq!(
            breadcrumb_segments("/项目/子"),
            vec![
                ("/".to_string(), "/".to_string()),
                ("项目".to_string(), "/项目".to_string()),
                ("子".to_string(), "/项目/子".to_string()),
            ]
        );
    }

    #[test]
    fn sort_puts_dirs_first_then_name_case_insensitively() {
        let entries = vec![
            entry("Zebra.txt", SftpEntryKind::File, false),
            entry("apple", SftpEntryKind::Dir, false),
            entry("beta.txt", SftpEntryKind::File, false),
            entry("Alpha", SftpEntryKind::Dir, false),
            entry("link-to-dir", SftpEntryKind::Symlink, true),
            entry("link-to-file", SftpEntryKind::Symlink, false),
        ];
        let sorted: Vec<&str> = sorted_filtered_entries(&entries, "")
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            sorted,
            vec![
                "Alpha",
                "apple",
                "link-to-dir",
                "beta.txt",
                "link-to-file",
                "Zebra.txt",
            ]
        );
    }

    #[test]
    fn filter_is_case_insensitive_substring() {
        let entries = vec![
            entry("README.md", SftpEntryKind::File, false),
            entry("src", SftpEntryKind::Dir, false),
            entry("Cargo.toml", SftpEntryKind::File, false),
        ];
        let names: Vec<&str> = sorted_filtered_entries(&entries, "a")
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(names, vec!["Cargo.toml", "README.md"]);
    }

    #[test]
    fn human_size_scales_units() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1024), "1.0K");
        assert_eq!(human_size(1536), "1.5K");
        assert_eq!(human_size(1024 * 1024), "1.0M");
    }

    #[test]
    fn mode_string_renders_rwx() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o644), "rw-r--r--");
        assert_eq!(mode_string(0o000), "---------");
        assert_eq!(mode_string(0o777), "rwxrwxrwx");
    }
}

#[cfg(test)]
mod gpui_tests {
    use super::SftpEdit;
    use crate::ui::app::LyrelApp;
    use gpui_kit::component::input::InputState;
    use gpui_kit::{AppContext, Entity, Focusable as _, TestAppContext, VisualTestContext};
    use lyrel_core::core::config::RightPanelTab;
    use lyrel_ui_base::config::Config;
    use lyrel_ui_base::session::Session;

    fn harness(cx: &mut TestAppContext) -> (Entity<LyrelApp>, VisualTestContext) {
        lyrel_ui_base::config::pin_test_config_dir();
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            cx.set_global(Config::default());
            crate::ui::keymap::init(cx);
        });
        let window = cx.add_window(|window, cx| {
            let app =
                cx.new(|cx| LyrelApp::with_session(None, Some(Session::default()), window, cx));
            gpui_kit::component::Root::new(app, window, cx)
        });
        cx.background_executor.run_until_parked();
        let app = window
            .update(cx, |root, _, _| {
                root.view()
                    .clone()
                    .downcast::<LyrelApp>()
                    .unwrap_or_else(|_| panic!("window root wraps a LyrelApp"))
            })
            .unwrap();
        let vcx = VisualTestContext::from_window(window.into(), cx);
        (app, vcx)
    }

    fn panel(app: &Entity<LyrelApp>, vcx: &mut VisualTestContext) -> (bool, RightPanelTab) {
        vcx.update(|_, cx| {
            let app = app.read(cx);
            (app.right_panel_visible, app.right_panel_tab)
        })
    }

    /// The edit box owns the focus while the form is up, so taking the form
    /// down has to hand the focus back.
    ///
    /// It did not. Naming a new folder and then pressing Escape left the caret
    /// on an element that had stopped rendering, and the next keystroke went
    /// nowhere until you clicked. `ssh_prompt` asserts in a comment *and* a
    /// test that every overlay in the app hands focus back on the way out;
    /// these four forms were the counterexample, and `sftp_cancel_edit` could
    /// not have done it anyway — it took no `Window` at all.
    #[gpui_kit::test]
    fn cancelling_the_edit_form_hands_focus_back(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);

        // One update, no frame in between: the harness has no panel to draw
        // the box in, so a frame would count its focus as lost and hand it back
        // to the app before the cancel ever ran.
        app.update_in(&mut vcx, |app, window, cx| {
            let input = cx.new(|cx| InputState::new(window, cx));
            input.update(cx, |s, cx| s.focus(window, cx));
            let handle = input.read(cx).focus_handle(cx);
            app.sftp_panel.editing = Some(SftpEdit::NewFolder(input));
            assert!(
                handle.is_focused(window),
                "the box should hold focus while the form is up"
            );
            app.sftp_cancel_edit(window, cx);
            assert!(app.sftp_panel.editing.is_none(), "the form is down");
            assert!(
                !handle.is_focused(window),
                "the focus the box held must have gone somewhere still on screen"
            );
        });
    }

    #[gpui_kit::test]
    fn toggle_sftp_opens_files_then_closes_the_panel(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.right_panel_visible = false;
            app.toggle_sftp(window, cx);
        });
        assert_eq!(panel(&app, &mut vcx), (true, RightPanelTab::Files));

        app.update_in(&mut vcx, |app, window, cx| app.toggle_sftp(window, cx));
        assert!(!panel(&app, &mut vcx).0, "second press should close");

        app.update_in(&mut vcx, |app, window, cx| app.toggle_sftp(window, cx));
        assert_eq!(panel(&app, &mut vcx), (true, RightPanelTab::Files));
    }

    #[gpui_kit::test]
    fn toggle_sftp_switches_tabs_before_it_closes(cx: &mut TestAppContext) {
        let (app, mut vcx) = harness(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.set_right_panel_tab(RightPanelTab::Info, window, cx);
            app.toggle_sftp(window, cx);
        });
        assert_eq!(panel(&app, &mut vcx), (true, RightPanelTab::Files));
    }
}
