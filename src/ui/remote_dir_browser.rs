//! Shared Host-backed read-only remote directory browser.
//!
//! Used by Settings → Sessions as well as workbench flows (Command Palette
//! `Open Folder as Group`, Pinned Group `Set Folder`, Editor `Save As`, and
//! New Workspace initial directory). Every directory listing runs through
//! `HostOps` on the owning host's background pool and holds remote paths as
//! opaque strings without interpreting them with local-OS path semantics.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{ActiveTheme as _, FocusTrapElement as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, ElementId, EntityId, FocusHandle, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, px, rems,
};
use lyrel_core::host::Entry;
use lyrel_ui_base::host_ops::{HostId, HostOps, SharedHost};
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_workbench_editor::code_editor::BufferId;

use crate::core::group_key::{GroupId, GroupKey};
use crate::ui::app::LyrelApp;

/// Which entries a [`RemoteDirectoryBrowser`] displays and allows confirming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowserMode {
    /// Directory picker: shows only real subdirectories and confirms `current`.
    DirectoriesOnly,
    /// Image picker: shows subdirectories plus supported image files and
    /// confirms `selected_file`.
    ImageFiles,
}

fn is_supported_image_file(name: &str) -> bool {
    let path = Path::new(name);
    lyrel_workbench_editor::code_editor::markdown::images::ImageFormat::from_extension(path)
        .is_some()
        || path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

/// State for a single Host-backed read-only remote directory browser overlay.
///
/// `token` is issued from the owner's monotonic counter on every open and
/// navigation so late responses from cancelled or superseded listings are
/// discarded cleanly.
pub(crate) struct RemoteDirectoryBrowser {
    pub(crate) host: HostId,
    pub(crate) connection: SharedHost,
    /// Current directory, held verbatim in the remote host's spelling.
    pub(crate) current: PathBuf,
    /// Remote home directory reported by the host when connected, if known.
    pub(crate) home: Option<PathBuf>,
    pub(crate) mode: BrowserMode,
    pub(crate) selected_file: Option<PathBuf>,
    pub(crate) selected_index: Option<usize>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) loading: bool,
    pub(crate) error: Option<String>,
    pub(crate) token: u64,
    /// Focus handle for the dialog card so Escape/Enter stay trapped inside.
    pub(crate) focus: FocusHandle,
    /// Focus handle to restore when the overlay closes.
    pub(crate) return_focus: Option<FocusHandle>,
}

impl RemoteDirectoryBrowser {
    pub(crate) fn new(
        host: HostId,
        connection: SharedHost,
        start: PathBuf,
        home: Option<PathBuf>,
        token: u64,
        focus: FocusHandle,
        return_focus: Option<FocusHandle>,
    ) -> Self {
        Self {
            host,
            connection,
            current: start,
            home,
            mode: BrowserMode::DirectoriesOnly,
            selected_file: None,
            selected_index: None,
            entries: Vec::new(),
            loading: true,
            error: None,
            token,
            focus,
            return_focus,
        }
    }

    pub(crate) fn with_mode(mut self, mode: BrowserMode) -> Self {
        self.mode = mode;
        self
    }

    pub(crate) fn windows_paths(&self) -> bool {
        self.connection.separator() == '\\'
    }

    /// Only allow confirming once the current directory's listing has landed
    /// without error.
    pub(crate) fn ready(&self) -> bool {
        !self.loading && self.error.is_none()
    }

    pub(crate) fn can_confirm(&self) -> bool {
        self.ready()
            && match self.mode {
                BrowserMode::DirectoriesOnly => true,
                BrowserMode::ImageFiles => self.selected_file.is_some(),
            }
    }

    pub(crate) fn select_file(&mut self, path: PathBuf) {
        self.selected_file = Some(path);
    }

    pub(crate) fn step_selection(&mut self, forward: bool) {
        let len = self.entries.len();
        if len == 0 {
            self.selected_index = None;
            return;
        }
        let next = match self.selected_index {
            Some(ix) if ix < len => {
                if forward {
                    (ix + 1) % len
                } else {
                    (ix + len - 1) % len
                }
            }
            _ => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
        };
        self.selected_index = Some(next);
        if self.mode == BrowserMode::ImageFiles {
            let entry = &self.entries[next];
            if entry.is_dir {
                self.selected_file = None;
            } else {
                self.selected_file = Some(self.connection.join(&self.current, &entry.name));
            }
        }
    }

    pub(crate) fn selected_dir_target(&self) -> Option<PathBuf> {
        let ix = self.selected_index?;
        let entry = self.entries.get(ix)?;
        entry
            .is_dir
            .then(|| self.connection.join(&self.current, &entry.name))
    }

    pub(crate) fn parent(&self) -> Option<PathBuf> {
        host_parent(&self.current, self.windows_paths())
    }

    pub(crate) fn begin_navigation(&mut self, target: PathBuf, token: u64) {
        self.token = token;
        self.current = target;
        self.selected_file = None;
        self.selected_index = None;
        self.loading = true;
        self.error = None;
    }

    /// Apply a completed `read_dir` result if the token, host id, and live
    /// connection identity still match. Returns `true` when accepted.
    pub(crate) fn apply_listing(
        &mut self,
        token: u64,
        host: HostId,
        connection: &SharedHost,
        result: std::io::Result<Vec<Entry>>,
    ) -> bool {
        if self.token != token || self.host != host || !Arc::ptr_eq(&self.connection, connection) {
            return false;
        }
        match result {
            Ok(mut entries) => {
                self.loading = false;
                self.error = None;
                self.selected_file = None;
                self.selected_index = None;
                match self.mode {
                    BrowserMode::DirectoriesOnly => {
                        // Read-only directory browser: show only real subdirectories.
                        entries.retain(|entry| entry.is_dir && !entry.is_symlink);
                        entries.sort_by(|a, b| a.name.cmp(&b.name));
                    }
                    BrowserMode::ImageFiles => {
                        entries.retain(|entry| {
                            !entry.is_symlink
                                && (entry.is_dir || is_supported_image_file(&entry.name))
                        });
                        entries.sort_by(|a, b| {
                            b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name))
                        });
                    }
                }
                self.entries = entries;
            }
            Err(error) => {
                self.loading = false;
                self.error = Some(error.to_string());
            }
        }
        true
    }

    /// Verify that the host is still connected on the exact same connection
    /// instance that served this browser's listings.
    pub(crate) fn is_connection_live(&self, cx: &App) -> bool {
        HostRegistry::lookup(cx, self.host)
            .filter(|current| current.is_connected())
            .is_some_and(|current| Arc::ptr_eq(&current, &self.connection))
    }
}

/// Parent directory of `path` using the owning host's separator rules.
///
/// Never interprets remote paths with local-OS `std::path::Path::parent`.
/// Windows hosts recognize both `/` and `\`; POSIX hosts recognize only `/`.
pub(crate) fn host_parent(path: &Path, windows_paths: bool) -> Option<PathBuf> {
    let sep = if windows_paths { '\\' } else { '/' };
    lyrel_core::host::path::parent(path, sep)
}

/// Callbacks that connect the shared directory browser overlay to its owner
/// (`SettingsWindow` or `LyrelApp`).
pub(crate) struct RemoteDirBrowserCallbacks<V: 'static> {
    pub(crate) on_browse: Rc<dyn Fn(&mut V, PathBuf, &mut Window, &mut Context<V>)>,
    pub(crate) on_select_file: Option<Rc<dyn Fn(&mut V, PathBuf, &mut Window, &mut Context<V>)>>,
    pub(crate) on_step: Option<Rc<dyn Fn(&mut V, bool, &mut Window, &mut Context<V>)>>,
    pub(crate) on_cancel: Rc<dyn Fn(&mut V, &mut Window, &mut Context<V>)>,
    pub(crate) on_confirm: Rc<dyn Fn(&mut V, &mut Window, &mut Context<V>)>,
    pub(crate) secondary_action: Option<(
        &'static str,
        Rc<dyn Fn(&mut V, &mut Window, &mut Context<V>)>,
    )>,
}

/// Render the shared remote directory browser dialog overlay.
pub(crate) fn render_remote_directory_overlay<V: 'static>(
    browser: &RemoteDirectoryBrowser,
    id_prefix: &'static str,
    title: &'static str,
    confirm_label: &'static str,
    callbacks: RemoteDirBrowserCallbacks<V>,
    cx: &mut Context<V>,
) -> AnyElement {
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let danger = theme.danger;
    let fg = theme.foreground;
    let mono = theme.mono_font_family.clone();
    let sf = crate::ui::dialog::popover_rungs(cx);
    let hover = gpui_kit::rgb(sf.hover);

    let home = browser.home.clone().filter(|home| home != &browser.current);
    let parent = browser.parent();
    let ready = browser.ready();

    let id = |suffix: &str| ElementId::Name(SharedString::from(format!("{id_prefix}-{suffix}")));

    let on_browse_home = callbacks.on_browse.clone();
    let home_target = home.clone();
    let on_browse_up = callbacks.on_browse.clone();
    let parent_target = parent.clone();

    let mut body = v_flex()
        .w_full()
        .min_h_0()
        .gap(px(8.))
        .child(
            div()
                .id(id("current"))
                .test_support()
                .w_full()
                .px(px(8.))
                .py(px(6.))
                .rounded(lyrel_ui_base::rounding::ROW_RADIUS)
                .bg(crate::ui::dialog::well_fill(cx))
                .font_family(mono)
                .text_size(rems(12. / 16.))
                .text_color(fg)
                .truncate()
                .child(browser.current.to_string_lossy().into_owned()),
        )
        .child(
            h_flex()
                .items_center()
                .gap(px(6.))
                .child(
                    crate::ui::dialog::button(
                        id("home"),
                        t(L10nKey::SettingsWdHome),
                        crate::ui::dialog::Tone::Secondary,
                        home_target.is_some(),
                        sf,
                        cx,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(target) = home_target.clone() {
                                on_browse_home(this, target, window, cx);
                            }
                        }),
                    )
                    .test_support(),
                )
                .child(
                    crate::ui::dialog::button(
                        id("up"),
                        "..",
                        crate::ui::dialog::Tone::Secondary,
                        parent_target.is_some(),
                        sf,
                        cx,
                        cx.listener(move |this, _, window, cx| {
                            if let Some(target) = parent_target.clone() {
                                on_browse_up(this, target, window, cx);
                            }
                        }),
                    )
                    .test_support(),
                ),
        );

    if browser.loading {
        body = body.child(
            div()
                .id(id("loading"))
                .test_support()
                .px(px(8.))
                .py(px(10.))
                .text_size(rems(12. / 16.))
                .text_color(muted)
                .child(t(L10nKey::SftpLoading)),
        );
    }
    if let Some(error) = &browser.error {
        body = body.child(
            div()
                .id(id("error"))
                .test_support()
                .px(px(8.))
                .py(px(10.))
                .text_size(rems(12. / 16.))
                .text_color(danger)
                .child(error.clone()),
        );
    }
    if ready {
        let mut list = v_flex()
            .id(id("entries"))
            .test_support()
            .w_full()
            .max_h(px(280.))
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(1.));
        if browser.entries.is_empty() {
            list = list.child(
                div()
                    .id(id("empty"))
                    .test_support()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(rems(12. / 16.))
                    .text_color(muted)
                    .child(t(L10nKey::SftpEmptyDirectory)),
            );
        }
        let selected_bg = cx.theme().list_active;
        for (ix, entry) in browser.entries.iter().enumerate() {
            let name = entry.name.clone();
            let child = browser.connection.join(&browser.current, &entry.name);
            let is_dir = entry.is_dir;
            let is_selected = (!is_dir && browser.selected_file.as_ref() == Some(&child))
                || browser.selected_index == Some(ix);
            let on_browse = callbacks.on_browse.clone();
            let on_select = callbacks.on_select_file.clone();
            let label = if is_dir {
                format!("{name}/")
            } else {
                name.clone()
            };
            let mut row = h_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "{id_prefix}-entry-{name}"
                ))))
                .test_support()
                .items_center()
                .h(px(26.))
                .px(px(8.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(fg)
                .hover(move |s| s.bg(hover));
            if is_selected {
                row = row.bg(selected_bg).font_weight(FontWeight::MEDIUM);
            }
            list = list.child(
                row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(rems(12. / 16.))
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    if is_dir {
                        on_browse(this, child.clone(), window, cx);
                    } else if let Some(on_select) = &on_select {
                        on_select(this, child.clone(), window, cx);
                    }
                })),
            );
        }
        body = body.child(list);
    }

    let on_cancel_btn = callbacks.on_cancel.clone();
    let on_confirm_btn = callbacks.on_confirm.clone();
    let can_confirm = browser.can_confirm();
    let mut footer = h_flex().flex_1().gap(px(8.)).child(
        crate::ui::dialog::button(
            id("cancel"),
            t(L10nKey::Cancel),
            crate::ui::dialog::Tone::Secondary,
            true,
            sf,
            cx,
            cx.listener(move |this, _, window, cx| {
                on_cancel_btn(this, window, cx);
            }),
        )
        .test_support(),
    );
    if let Some((secondary_label, on_secondary)) = callbacks.secondary_action {
        footer = footer.child(
            crate::ui::dialog::button(
                id("secondary"),
                secondary_label,
                crate::ui::dialog::Tone::Secondary,
                true,
                sf,
                cx,
                cx.listener(move |this, _, window, cx| {
                    on_secondary(this, window, cx);
                }),
            )
            .test_support(),
        );
    }
    let footer = footer.child(div().flex_1()).child(
        crate::ui::dialog::button(
            id("confirm"),
            confirm_label,
            crate::ui::dialog::Tone::Primary,
            can_confirm,
            sf,
            cx,
            cx.listener(move |this, _, window, cx| {
                on_confirm_btn(this, window, cx);
            }),
        )
        .test_support(),
    );

    let on_cancel_key = callbacks.on_cancel;
    let on_confirm_key = callbacks.on_confirm;
    let on_browse_key = callbacks.on_browse;
    let on_step_key = callbacks.on_step;
    let selected_dir_target = browser.selected_dir_target();
    let card = crate::ui::dialog::card(id("dialog"), title, 560., cx)
        .max_w_full()
        .max_h_full()
        .child(crate::ui::dialog::header(title, cx))
        .child(
            div()
                .id(id("body"))
                .test_support()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .py_2()
                .child(body),
        )
        .child(crate::ui::dialog::footer(cx).child(footer))
        .focus_trap(id("focus-trap"), &browser.focus)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if let Some(step) =
                lyrel_ui_base::config::picker_ctrl_jk_step(&event.keystroke, false, cx)
            {
                if let Some(on_step) = &on_step_key {
                    on_step(this, step.is_down(), window, cx);
                }
                cx.stop_propagation();
                return;
            }
            match event.keystroke.key.as_str() {
                "escape" => {
                    on_cancel_key(this, window, cx);
                    cx.stop_propagation();
                }
                "enter" => {
                    if let Some(target) = selected_dir_target.clone() {
                        on_browse_key(this, target, window, cx);
                    } else {
                        on_confirm_key(this, window, cx);
                    }
                    cx.stop_propagation();
                }
                "down" | "up" if !event.keystroke.modifiers.modified() => {
                    if let Some(on_step) = &on_step_key {
                        on_step(this, event.keystroke.key == "down", window, cx);
                    }
                    cx.stop_propagation();
                }
                _ => {}
            }
        }));

    div()
        .id(id("overlay"))
        .test_support()
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p_3()
        .bg(crate::ui::theme::overlay_background(cx))
        .child(crate::ui::dialog::enter(id("dialog-entrance"), card, cx))
        .into_any_element()
}

/// What a workbench-level remote directory browser will do when confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RemoteDirPurpose {
    OpenFolderAsGroup,
    SetGroupFolder(GroupId),
    EditorSaveAs { id: BufferId },
    NewWorkspaceInitialDir,
    GoToDirectory,
    MarkdownInsertImage { id: BufferId, editor: EntityId },
}

impl RemoteDirPurpose {
    fn mode(self) -> BrowserMode {
        match self {
            Self::MarkdownInsertImage { .. } => BrowserMode::ImageFiles,
            Self::OpenFolderAsGroup
            | Self::SetGroupFolder(_)
            | Self::EditorSaveAs { .. }
            | Self::NewWorkspaceInitialDir
            | Self::GoToDirectory => BrowserMode::DirectoriesOnly,
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::OpenFolderAsGroup => t(L10nKey::CmdOpenFolderAsGroup),
            Self::SetGroupFolder(_) => t(L10nKey::SidebarSetGroupFolder),
            Self::EditorSaveAs { .. } => t(L10nKey::EditorSaveAsAction),
            Self::NewWorkspaceInitialDir => t(L10nKey::RemoteDirChooseFolder),
            Self::GoToDirectory => t(L10nKey::CmdGoToDirectory),
            Self::MarkdownInsertImage { .. } => t(L10nKey::MarkdownInsertImage),
        }
    }

    fn confirm_label(self) -> &'static str {
        match self {
            Self::OpenFolderAsGroup
            | Self::SetGroupFolder(_)
            | Self::EditorSaveAs { .. }
            | Self::NewWorkspaceInitialDir
            | Self::GoToDirectory => t(L10nKey::RemoteDirChooseFolder),
            Self::MarkdownInsertImage { .. } => t(L10nKey::MarkdownInsertImage),
        }
    }
}

pub(crate) struct WorkbenchDirBrowser {
    pub(crate) browser: RemoteDirectoryBrowser,
    pub(crate) purpose: RemoteDirPurpose,
}

impl LyrelApp {
    pub(crate) fn open_remote_dir_browser(
        &mut self,
        host: HostId,
        connection: SharedHost,
        start: PathBuf,
        home: Option<PathBuf>,
        purpose: RemoteDirPurpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        self.remote_dir_browser_seq += 1;
        let token = self.remote_dir_browser_seq;
        self.remote_dir_browser = Some(WorkbenchDirBrowser {
            browser: RemoteDirectoryBrowser::new(
                host,
                connection,
                start.clone(),
                home,
                token,
                focus.clone(),
                window.focused(cx),
            )
            .with_mode(purpose.mode()),
            purpose,
        });
        window.focus(&focus, cx);
        cx.notify();
        self.browse_remote_dir(start, window, cx);
    }

    pub(crate) fn browse_remote_dir(
        &mut self,
        target: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.remote_dir_browser.as_mut() else {
            return;
        };
        self.remote_dir_browser_seq += 1;
        let token = self.remote_dir_browser_seq;
        state.browser.begin_navigation(target.clone(), token);
        let host = state.browser.host;
        let owner = state.browser.connection.clone();
        HostOps::run_in(
            owner.clone(),
            window,
            cx,
            move |host| host.read_dir(&target, None),
            move |this, result, _window, cx| {
                this.remote_dir_landed(token, host, owner, result, cx);
            },
        );
    }

    pub(crate) fn remote_dir_landed(
        &mut self,
        token: u64,
        host: HostId,
        connection: SharedHost,
        result: std::io::Result<Vec<Entry>>,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.remote_dir_browser.as_mut() else {
            return;
        };
        if state
            .browser
            .apply_listing(token, host, &connection, result)
        {
            cx.notify();
        }
    }

    pub(crate) fn cancel_remote_dir_browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let return_focus = self
            .remote_dir_browser
            .take()
            .and_then(|state| state.browser.return_focus);
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn select_remote_dir_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(state) = self.remote_dir_browser.as_mut() {
            state.browser.select_file(path);
            cx.notify();
        }
    }

    pub(crate) fn remote_image_browser_upload_local(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.remote_dir_browser.take() else {
            return;
        };
        if let Some(handle) = state.browser.return_focus {
            window.focus(&handle, cx);
        }
        if let RemoteDirPurpose::MarkdownInsertImage { id, editor } = state.purpose
            && let Some(resources) = self.editor.read(cx).markdown_resources(id)
        {
            resources.update(cx, |host, cx| {
                host.prompt_local_image(editor, cx);
            });
        }
        cx.notify();
    }

    pub(crate) fn confirm_remote_dir_browser(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.remote_dir_browser.as_ref() else {
            return;
        };
        if !state.browser.can_confirm() {
            return;
        }
        let host = state.browser.host;
        let directory = state.browser.current.clone();
        let selected_file = state.browser.selected_file.clone();
        let connection = state.browser.connection.clone();
        let purpose = state.purpose;
        if !state.browser.is_connection_live(cx) {
            self.remote_dir_browser = None;
            cx.notify();
            return;
        }
        let return_focus = self
            .remote_dir_browser
            .take()
            .and_then(|state| state.browser.return_focus);
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        }
        match purpose {
            RemoteDirPurpose::OpenFolderAsGroup => {
                let id = self.pin_folder(directory, cx);
                self.new_tab_in_group(GroupKey::Pinned(id), window, cx);
            }
            RemoteDirPurpose::SetGroupFolder(id) => {
                self.set_group_folder(id, Some(directory), cx);
            }
            RemoteDirPurpose::EditorSaveAs { id } => {
                self.editor.update(cx, |editor, cx| {
                    editor.apply_save_as_directory(id, directory, window, cx);
                });
            }
            RemoteDirPurpose::NewWorkspaceInitialDir => {
                self.switcher_form_set_directory(Some(directory), window, cx);
            }
            RemoteDirPurpose::GoToDirectory => {
                self.apply_go_to_directory(host, directory, window, cx);
            }
            RemoteDirPurpose::MarkdownInsertImage { id, editor } => {
                if let Some(path) = selected_file
                    && let Some(resources) = self.editor.read(cx).markdown_resources(id)
                {
                    resources.update(cx, |host, cx| {
                        host.import_remote_image(editor, connection, path, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    /// Open `Go to Directory…` backed by the workspace's target Host (#574).
    pub(crate) fn go_to_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_host = self.spawn_host(cx);
        self.go_to_directory_on_host(target_host, window, cx);
    }

    /// Open `Go to Directory…` backed by `target_host` (#574).
    ///
    /// Remote hosts browse through the shared Host-backed directory picker
    /// without interpreting remote paths locally; local hosts use the native
    /// folder picker.
    pub(crate) fn go_to_directory_on_host(
        &mut self,
        target_host: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !target_host.is_local() {
            let Some(connection) =
                HostRegistry::lookup(cx, target_host).filter(|h| h.is_connected())
            else {
                HostOps::notify_err(
                    window,
                    cx,
                    t(L10nKey::CmdGoToDirectory),
                    &std::io::Error::new(
                        std::io::ErrorKind::NotConnected,
                        t(L10nKey::BrowserHtmlHostDisconnected),
                    ),
                );
                return;
            };
            let home = crate::ui::desktop_lookups::home_for_host(cx, target_host);
            let start = self
                .context_pane(window, cx)
                .filter(|leaf| leaf.read(cx).host_id() == target_host)
                .and_then(|leaf| leaf.read(cx).cwd())
                .or_else(|| home.clone())
                .unwrap_or_else(|| {
                    if connection.separator() == '\\' {
                        PathBuf::from("C:\\")
                    } else {
                        PathBuf::from("/")
                    }
                });
            self.open_remote_dir_browser(
                target_host,
                connection,
                start,
                home,
                RemoteDirPurpose::GoToDirectory,
                window,
                cx,
            );
            return;
        }
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t(L10nKey::CmdGoToDirectory).into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(dir) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.apply_go_to_directory(HostId::LOCAL, dir, window, cx);
                });
            }
        })
        .detach();
    }

    /// Execute `Go to Directory…` once a directory on `target_host` is chosen (#574).
    ///
    /// Changes directory in place ONLY when the context pane belongs to
    /// `target_host`, the shell is confirmed idle, and the input line is
    /// confirmed empty. Otherwise opens a new pane to the right in the same
    /// workspace starting a shell in `dir` on `target_host` and focuses it,
    /// leaving the original task and draft untouched.
    pub(crate) fn apply_go_to_directory(
        &mut self,
        target_host: HostId,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let context = self.context_pane(window, cx);
        if let Some(leaf) = context.as_ref()
            && leaf.read(cx).can_cd_in_place(target_host, cx)
        {
            let shell_program = leaf.read(cx).shell_program();
            let windows_paths = HostRegistry::lookup(cx, target_host)
                .map(|h| h.separator() == '\\')
                .unwrap_or(cfg!(windows) && target_host.is_local());
            let cmd = crate::legacy_terminal::view::cd_command_for_directory(
                &dir,
                shell_program.as_deref(),
                windows_paths,
            );
            leaf.read(cx).run_command_line(&cmd);
            self.focus_leaf(&crate::ui::pane::PaneSlot::Ready(leaf.clone()), window, cx);
            cx.notify();
            return;
        }

        use crate::ui::tab::presentation::SpawnAs;
        let spawn = if target_host == self.spawn_host(cx) {
            let shell = context
                .as_ref()
                .filter(|leaf| {
                    let view = leaf.read(cx);
                    view.host_id() == target_host
                        && (!target_host.is_local()
                            || (view.remote_context().is_none() && view.ssh_spec().is_none()))
                })
                .and_then(|leaf| leaf.read(cx).shell_spec());
            SpawnAs::Shell(shell)
        } else if let Some(spec) = context
            .as_ref()
            .filter(|leaf| leaf.read(cx).host_id() == target_host)
            .and_then(|leaf| leaf.read(cx).ssh_spec())
        {
            SpawnAs::Ssh(crate::ui::ssh_connect::resolve_persisted_ssh_spec(spec, cx))
        } else {
            SpawnAs::Shell(None)
        };

        if self.tabs.is_empty() {
            let shell = match spawn {
                SpawnAs::Shell(shell) => shell,
                SpawnAs::Ssh(_) => None,
            };
            self.new_tab_slot(Some(dir), shell, window, cx);
        } else {
            self.split_slot(
                gpui_kit::Axis::Horizontal,
                Some(spawn),
                Some(dir),
                window,
                cx,
            );
        }
    }

    /// Pick local files, folders (where the OS dialog allows mixed selection),
    /// or photos and insert them into the target terminal pane through the
    /// verified upload-then-deliver path (#574, #571).
    pub(crate) fn insert_path_or_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .context_pane(window, cx)
            .or_else(|| self.focused_leaf(window, cx))
        else {
            return;
        };
        let target_weak = target.downgrade();
        // macOS NSOpenPanel supports picking both files and directories in one
        // sheet; Windows IFileOpenDialog requires files-only or folders-only.
        let directories = cfg!(target_os = "macos");
        let rx = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories,
            multiple: true,
            prompt: Some(t(L10nKey::CmdInsertPathOrFile).into()),
        });
        cx.spawn(async move |_this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && !paths.is_empty()
            {
                let _ = target_weak.update(cx, |view, cx| {
                    view.paste_local_paths(paths, cx);
                });
            }
        })
        .detach();
    }

    /// Insert local paths into the current context/focused terminal pane
    /// through the verified upload-then-deliver path (#574, #571).
    #[cfg(test)]
    pub(crate) fn insert_local_paths_into_context_pane(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self
            .context_pane(window, cx)
            .or_else(|| self.focused_leaf(window, cx))
        else {
            return false;
        };
        target.update(cx, |view, cx| {
            view.paste_local_paths(paths, cx);
        });
        true
    }

    pub(crate) fn render_remote_dir_browser_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.remote_dir_browser.as_ref()?;
        let secondary_action =
            matches!(state.purpose, RemoteDirPurpose::MarkdownInsertImage { .. }).then(|| {
                (
                    t(L10nKey::MarkdownInsertImageFromLocal),
                    Rc::new(
                        |this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            this.remote_image_browser_upload_local(window, cx);
                        },
                    ) as Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>,
                )
            });
        Some(render_remote_directory_overlay(
            &state.browser,
            "remote-directory",
            state.purpose.title(),
            state.purpose.confirm_label(),
            RemoteDirBrowserCallbacks {
                on_browse: Rc::new(|this: &mut Self, target, window, cx| {
                    this.browse_remote_dir(target, window, cx);
                }),
                on_select_file: Some(Rc::new(|this: &mut Self, path, _window, cx| {
                    this.select_remote_dir_file(path, cx);
                })),
                on_step: Some(Rc::new(|this: &mut Self, forward, _window, cx| {
                    if let Some(state) = this.remote_dir_browser.as_mut() {
                        state.browser.step_selection(forward);
                        cx.notify();
                    }
                })),
                on_cancel: Rc::new(|this: &mut Self, window, cx| {
                    this.cancel_remote_dir_browser(window, cx);
                }),
                on_confirm: Rc::new(|this: &mut Self, window, cx| {
                    this.confirm_remote_dir_browser(window, cx);
                }),
                secondary_action,
            },
            cx,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_parent_walks_posix_paths_and_stops_at_root() {
        assert_eq!(
            host_parent(Path::new("/home/dev/repo"), false).as_deref(),
            Some(Path::new("/home/dev"))
        );
        assert_eq!(
            host_parent(Path::new("/home"), false).as_deref(),
            Some(Path::new("/"))
        );
        assert_eq!(host_parent(Path::new("/"), false), None);
        assert_eq!(
            host_parent(Path::new("dev/repo"), false).as_deref(),
            Some(Path::new("dev"))
        );
        assert_eq!(host_parent(Path::new("repo"), false), None);
    }

    #[test]
    fn host_parent_walks_windows_paths_and_stops_at_drive_root() {
        assert_eq!(
            host_parent(Path::new("C:\\Users\\dev"), true).as_deref(),
            Some(Path::new("C:\\Users"))
        );
        assert_eq!(
            host_parent(Path::new("C:\\Users"), true).as_deref(),
            Some(Path::new("C:\\"))
        );
        assert_eq!(host_parent(Path::new("C:\\"), true), None);
        assert_eq!(
            host_parent(Path::new("/x"), true).as_deref(),
            Some(Path::new("/"))
        );
        assert_eq!(
            host_parent(Path::new("C:/Users/dev"), true).as_deref(),
            Some(Path::new("C:/Users"))
        );
        assert_eq!(host_parent(Path::new(r"\\server\share"), true), None);
        assert_eq!(
            host_parent(Path::new(r"\\server\share\dir"), true).as_deref(),
            Some(Path::new(r"\\server\share"))
        );
    }

    #[test]
    fn host_parent_uses_the_owning_hosts_separator_rules() {
        assert_eq!(
            host_parent(Path::new("/home/dev\\repo"), false).as_deref(),
            Some(Path::new("/home"))
        );
        assert_eq!(
            host_parent(Path::new("/home/dev\\repo"), true).as_deref(),
            Some(Path::new("/home/dev"))
        );
        assert_eq!(
            host_parent(Path::new("C:\\Users/dev"), true).as_deref(),
            Some(Path::new("C:\\Users"))
        );
    }

    struct FakeRemoteHost {
        id: HostId,
        inner: SharedHost,
        dirs: std::collections::HashMap<PathBuf, Vec<Entry>>,
    }

    impl FakeRemoteHost {
        fn new(id: HostId) -> Arc<Self> {
            let dir = |name: &str| Entry {
                name: name.into(),
                is_dir: true,
                is_symlink: false,
                ignored: false,
            };
            let file = |name: &str| Entry {
                name: name.into(),
                is_dir: false,
                is_symlink: false,
                ignored: false,
            };
            let mut dirs = std::collections::HashMap::new();
            dirs.insert(PathBuf::from("/"), vec![dir("home")]);
            dirs.insert(PathBuf::from("/home"), vec![dir("dev")]);
            dirs.insert(
                PathBuf::from("/home/dev"),
                vec![dir("projects"), dir("work"), file("README.md")],
            );
            dirs.insert(PathBuf::from("/home/dev/projects"), vec![dir("lyrel")]);
            dirs.insert(PathBuf::from("/home/dev/work"), vec![]);
            Arc::new(Self {
                id,
                inner: lyrel_core::host::local::shared(),
                dirs,
            })
        }
    }

    impl lyrel_core::host::Host for FakeRemoteHost {
        fn id(&self) -> HostId {
            self.id
        }
        fn separator(&self) -> char {
            '/'
        }
        fn is_absolute(&self, p: &Path) -> bool {
            p.to_string_lossy().starts_with('/')
        }
        fn is_connected(&self) -> bool {
            true
        }
        fn is_machine_host(&self) -> bool {
            true
        }
        fn read_dir(&self, path: &Path, _root: Option<&Path>) -> std::io::Result<Vec<Entry>> {
            self.dirs
                .get(path)
                .cloned()
                .ok_or_else(|| std::io::Error::from(std::io::ErrorKind::NotFound))
        }
        fn stat(&self, p: &Path) -> std::io::Result<lyrel_core::host::Meta> {
            self.inner.stat(p)
        }
        fn read_file(&self, p: &Path, max: u64) -> std::io::Result<Vec<u8>> {
            self.inner.read_file(p, max)
        }
        fn canonicalize(&self, p: &Path) -> std::io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn search(
            &self,
            roots: &[PathBuf],
            query: &str,
            limit: usize,
            dirs: usize,
            hidden: bool,
        ) -> std::io::Result<Vec<lyrel_core::host::SearchHit>> {
            self.inner.search(roots, query, limit, dirs, hidden)
        }
        fn search_content(
            &self,
            roots: &[PathBuf],
            query: &lyrel_core::host::ContentQuery,
            limits: &lyrel_core::host::ContentLimits,
        ) -> std::io::Result<lyrel_core::host::ContentResults> {
            self.inner.search_content(roots, query, limits)
        }
        fn write_file(&self, p: &Path, bytes: &[u8]) -> std::io::Result<lyrel_core::host::Meta> {
            self.inner.write_file(p, bytes)
        }
        fn create_file_new(&self, p: &Path) -> std::io::Result<()> {
            self.inner.create_file_new(p)
        }
        fn create_dir(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
            self.inner.create_dir(p, recursive)
        }
        fn rename(&self, from: &Path, to: &Path) -> std::io::Result<()> {
            self.inner.rename(from, to)
        }
        fn remove(&self, p: &Path, recursive: bool) -> std::io::Result<()> {
            self.inner.remove(p, recursive)
        }
        fn repo_root(&self, p: &Path) -> std::io::Result<Option<PathBuf>> {
            self.inner.repo_root(p)
        }
        fn git(&self, cwd: &Path, args: &[&str]) -> std::io::Result<lyrel_core::host::Output> {
            self.inner.git(cwd, args)
        }
        fn shells(&self) -> std::io::Result<lyrel_core::core::shells::ShellInventory> {
            self.inner.shells()
        }
        fn watch(&self, dirs: &[PathBuf]) -> std::io::Result<lyrel_core::host::WatchSub> {
            self.inner.watch(dirs)
        }
    }

    fn settle_workbench_browser(
        app: &gpui_kit::Entity<LyrelApp>,
        vcx: &mut gpui_kit::VisualTestContext,
    ) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            let done = app.read_with(vcx, |app, _| {
                app.remote_dir_browser
                    .as_ref()
                    .is_none_or(|state| !state.browser.loading)
            });
            if done {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for remote directory browser"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn switch_app_to_connected_remote(
        app: &gpui_kit::Entity<LyrelApp>,
        vcx: &mut gpui_kit::VisualTestContext,
    ) -> HostId {
        let target = lyrel_ui_base::session::RemoteTarget::Direct {
            user: "dev".into(),
            host: "remote-528".into(),
            port: 22,
        };
        let host_id = target.host_id();
        let host: SharedHost = FakeRemoteHost::new(host_id);
        app.update_in(vcx, |app, window, cx| {
            lyrel_ui_base::session::WorkspaceStore::install_for_test(
                cx,
                lyrel_ui_base::session::WindowViews::default(),
            );
            HostRegistry::insert(cx, host.clone());
            lyrel_ui_base::desktop_lookups::publish_remote_home(
                cx,
                host_id,
                Some(PathBuf::from("/home/dev")),
            );
            let remote = lyrel_ui_base::session::RemoteRef::new(
                target,
                lyrel_ui_base::session::WorkspaceId::new(),
            );
            let ws = lyrel_ui_base::session::WorkspaceStore::claim_remote(cx, remote);
            app.switch_workspace(Some(ws), window, cx);
        });
        vcx.run_until_parked();
        host_id
    }

    #[gpui_kit::test]
    fn remote_workspace_offers_open_folder_as_group_and_set_group_folder_via_shared_browser(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        let host_id = switch_app_to_connected_remote(&app, &mut vcx);

        // 1. Command Palette offers Open Folder as Group on remote workspaces.
        app.update_in(&mut vcx, |app, window, cx| {
            let kinds: Vec<_> = app
                .search_input(window, cx)
                .build(cx)
                .actions
                .into_iter()
                .map(|c| c.kind)
                .collect();
            assert!(
                kinds.contains(&crate::ui::search::CommandKind::OpenFolderAsGroup),
                "remote workspace palette must offer Open Folder as Group"
            );
            app.open_folder_as_group(window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);

        // 2. Browsing into /home/dev/projects and confirming pins the folder.
        app.update_in(&mut vcx, |app, window, cx| {
            let state = app.remote_dir_browser.as_ref().unwrap();
            assert_eq!(state.browser.host, host_id);
            assert_eq!(state.browser.current, PathBuf::from("/home/dev"));
            app.browse_remote_dir(PathBuf::from("/home/dev/projects"), window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.confirm_remote_dir_browser(window, cx);
        });
        vcx.run_until_parked();

        app.read_with(&vcx, |app, _| {
            assert!(app.remote_dir_browser.is_none());
            assert!(
                app.sidebar_groups
                    .pinned
                    .iter()
                    .any(|g| g.folder.as_deref() == Some("/home/dev/projects")),
                "confirming Open Folder as Group pins the remote folder"
            );
        });

        // 3. Pinned Group Set Folder opens the shared browser and updates the group's folder.
        let group_id = app.update_in(&mut vcx, |app, window, cx| {
            app.new_empty_group(window, cx);
            let id = app.sidebar_groups.pinned.last().unwrap().id;
            app.pick_group_folder(id, window, cx);
            id
        });
        settle_workbench_browser(&app, &mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.browse_remote_dir(PathBuf::from("/home/dev/work"), window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.confirm_remote_dir_browser(window, cx);
        });
        vcx.run_until_parked();

        app.read_with(&vcx, |app, _| {
            assert!(app.remote_dir_browser.is_none());
            let group = app.sidebar_groups.get(group_id).unwrap();
            assert_eq!(group.folder.as_deref(), Some("/home/dev/work"));
        });
    }

    #[gpui_kit::test]
    fn new_workspace_from_remote_window_defaults_host_and_allows_picking_initial_dir(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        let host_id = switch_app_to_connected_remote(&app, &mut vcx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.open_workspace_form(window, cx);
        });

        app.read_with(&vcx, |app, _| {
            assert_eq!(
                app.switcher_form_host_id(),
                Some(host_id),
                "New Workspace from a remote window defaults to the current remote host"
            );
            assert_eq!(app.switcher_form_directory(), None);
        });

        app.update_in(&mut vcx, |app, window, cx| {
            app.switcher_form_browse_directory(window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.browse_remote_dir(PathBuf::from("/home/dev/projects"), window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.confirm_remote_dir_browser(window, cx);
        });
        vcx.run_until_parked();

        app.read_with(&vcx, |app, _| {
            assert!(app.remote_dir_browser.is_none());
            assert_eq!(
                app.switcher_form_directory(),
                Some(Path::new("/home/dev/projects"))
            );
        });
    }

    #[gpui_kit::test]
    fn settings_opened_from_connected_remote_workspace_defaults_host_selectors(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        let host_id = switch_app_to_connected_remote(&app, &mut vcx);

        let settings = crate::ui::settings::test_window::open(&app, &mut vcx);
        settings.read_with(&vcx, |settings, _| {
            let state = settings.active_settings().expect("settings open");
            assert_eq!(state.skills.host, host_id, "Skills defaults to remote host");
            assert_eq!(
                state.statistics.host, host_id,
                "Statistics defaults to remote host"
            );
            assert_eq!(
                state.sessions.host, host_id,
                "Sessions defaults to remote host"
            );
            assert_eq!(
                state.agent_hooks_host, host_id,
                "Integrations defaults to remote host"
            );
        });
    }

    #[gpui_kit::test]
    fn ctrl_jk_navigation_in_remote_dir_browser_honors_setting(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::Entity;
        use lyrel_ui_base::config::Config;

        lyrel_ui_base::config::pin_test_config_dir();
        let _lock = Config::lock_config_file();
        let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
        let _host_id = switch_app_to_connected_remote(&app, &mut vcx);

        app.update_in(&mut vcx, |app, window, cx| {
            app.open_folder_as_group(window, cx);
        });
        settle_workbench_browser(&app, &mut vcx);

        // Ensure at least two subdirectory entries exist for stepping.
        app.update(&mut vcx, |app, cx| {
            let state = app.remote_dir_browser.as_mut().expect("browser open");
            state.browser.entries = vec![
                Entry {
                    name: "alpha".into(),
                    is_dir: true,
                    is_symlink: false,
                    ignored: false,
                },
                Entry {
                    name: "beta".into(),
                    is_dir: true,
                    is_symlink: false,
                    ignored: false,
                },
            ];
            cx.notify();
        });
        vcx.run_until_parked();

        let sel = |app: &Entity<LyrelApp>, vcx: &mut gpui_kit::VisualTestContext| {
            app.read_with(vcx, |app, _| {
                app.remote_dir_browser
                    .as_ref()
                    .and_then(|s| s.browser.selected_index)
            })
        };

        // Default OFF: Ctrl+J does nothing.
        assert_eq!(sel(&app, &mut vcx), None);
        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(sel(&app, &mut vcx), None);

        // Enabled ON: Ctrl+J steps down (0 -> 1), Ctrl+K steps up (1 -> 0).
        vcx.update(|_, cx| cx.global_mut::<Config>().picker_ctrl_jk_navigation = true);
        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(sel(&app, &mut vcx), Some(0));

        vcx.simulate_keystrokes("ctrl-j");
        vcx.run_until_parked();
        assert_eq!(sel(&app, &mut vcx), Some(1));

        vcx.simulate_keystrokes("ctrl-k");
        vcx.run_until_parked();
        assert_eq!(sel(&app, &mut vcx), Some(0));
    }
}
