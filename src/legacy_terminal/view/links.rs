//! GPUI adaptation for Host-aware link interaction. `LinkInteraction` owns
//! targets, hover/probe transitions and retirement; this adapter supplies pane
//! context, schedules HostOps work and delivers navigation/clipboard effects.
use super::menus::{menu_row_with_hint, menu_row_with_text_hint};
use super::{LoopbackPlan, TerminalView};
use crate::legacy_terminal::link::{LinkAt, LinkInteraction};
use crate::legacy_terminal::search::LinkTarget;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{App, ClipboardItem, Context, Window, prelude::*, px};
use lyrel_core::core::config::LinkFileOpen;
use lyrel_ui_base::actions::{
    CopyLinkPathUnderPointer, CopyLinkUrlUnderPointer, OpenLinkInBrowser, OpenLinkInEditor,
    OpenLinkInSystemBrowser, OpenLinkUnderPointer, OpenLinkWithDefaultApp, RevealLinkUnderPointer,
};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::desktop_file::{OpenFileRequested, open_file_path, reveal_file_path};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};
use lyrel_ui_base::notification_history::NotificationWindowExt as _;
use lyrel_ui_base::scm_snapshot;
use lyrel_ui_base::web_preview::{
    OpenHtmlPreviewRequested, OpenWebPageRequested, WebOpenDestination,
};

type EnsureLoopbackFn = std::sync::Arc<
    dyn Fn(&crate::legacy_terminal::route::ForwardRoute, &str, u16) -> anyhow::Result<u16> + Send + Sync,
>;

#[cfg(test)]
struct TestLoopbackForwarder(EnsureLoopbackFn);

#[cfg(test)]
impl gpui_kit::Global for TestLoopbackForwarder {}

fn ensure_loopback_fn(cx: &App) -> EnsureLoopbackFn {
    #[cfg(test)]
    if let Some(custom) = cx.try_global::<TestLoopbackForwarder>() {
        return custom.0.clone();
    }
    let _ = cx;
    std::sync::Arc::new(|route, remote_host, remote_port| {
        crate::legacy_terminal::forward_client::ForwardClient::ensure_loopback(route, remote_host, remote_port)
            .map(|forward| forward.local_port)
    })
}

impl TerminalView {
    /// Same shape as `warn_paste_upload_failed`: one toast per failed open, so
    /// a broken `link_file_command` surfaces as a config problem instead of a
    /// "dead link" (#542). Spawn is all that is reported — a spawned opener
    /// that exits non-zero is nobody's to see.
    fn warn_file_open_failed(
        &self,
        path: &std::path::Path,
        reason: &std::io::Error,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        log::warn!("failed to open file link {}: {reason}", path.display());
        let path = path.display().to_string();
        let reason = reason.to_string();
        window.notify_app(
            lyrel_ui_base::host_ops::failure(
                lyrel_ui_base::i18n::t_fmt(
                    lyrel_ui_base::i18n::L10nKey::LinkFileOpenFailed,
                    &[("path", path.as_str()), ("error", reason.as_str())],
                ),
                &reason,
            )
            .pane(
                self.owner_workspace(),
                self.pane_id,
                self.pane_route().is_local(),
            ),
            cx,
        );
    }

    pub fn open_link_at(
        &mut self,
        col: usize,
        row: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.open_link_at_with_modifiers(col, row, false, window, cx)
    }

    pub fn open_link_at_with_modifiers(
        &mut self,
        col: usize,
        row: usize,
        shift: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !cx.global::<Config>().link_url {
            return false;
        }
        let destination = if shift {
            WebOpenDestination::SystemBrowser
        } else {
            WebOpenDestination::Browser
        };
        self.cancel_pending_link_click();
        match self.resolve_link_at(col, row, true, true, cx) {
            LinkAt::Found(LinkTarget::Url(url), ..) => {
                self.open_url_with_destination(&url, destination, window, cx)
            }
            LinkAt::Found(
                LinkTarget::File {
                    path,
                    line,
                    column,
                    is_dir,
                },
                ..,
            ) => {
                self.open_resolved_file_link(path, line, column, is_dir, destination, window, cx);
            }
            LinkAt::Unresolved { candidate, pending } => {
                if pending {
                    self.links.queue_click(col, row, shift);
                    self.pending_link_click_window = Some(window.window_handle());
                    return true;
                }
                return self.report_unresolved_link(&candidate, false, window, cx);
            }
            LinkAt::None => return false,
        }
        true
    }

    fn open_resolved_file_link(
        &mut self,
        path: std::path::PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        is_dir: bool,
        destination: WebOpenDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host_id = self.link_host_id();
        if is_lineless_html_file(&path, line, column, is_dir)
            && LinkInteraction::file_open_mode(host_id, cx.global::<Config>().file_open_mode())
                != LinkFileOpen::Command
        {
            cx.emit(OpenHtmlPreviewRequested {
                host_id,
                path,
                destination,
            });
        } else {
            self.open_file_link(path, line, column, is_dir, window, cx);
        }
    }

    pub(super) fn cancel_pending_link_click(&mut self) {
        self.links.cancel_pending_click();
        self.pending_link_click_window = None;
    }

    fn schedule_pending_link_click(&mut self, cx: &mut Context<Self>) {
        if self.links.pending_click().is_none() {
            return;
        }
        let Some(window_handle) = self.pending_link_click_window else {
            return;
        };
        let entity = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = entity.update(cx, |view, cx| {
                    view.complete_pending_link_click(window, cx);
                });
            });
        });
    }

    fn complete_pending_link_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pending) = self.links.pending_click() else {
            return;
        };
        if !self.focus_handle.is_focused(window) || pending.epoch != self.links.epoch() {
            self.cancel_pending_link_click();
            return;
        }
        if !cx.global::<Config>().link_url {
            self.cancel_pending_link_click();
            return;
        }
        let destination = if pending.shift {
            WebOpenDestination::SystemBrowser
        } else {
            WebOpenDestination::Browser
        };
        match self.resolve_link_at(pending.col, pending.row, true, true, cx) {
            LinkAt::Found(LinkTarget::Url(url), ..) => {
                self.cancel_pending_link_click();
                self.open_url_with_destination(&url, destination, window, cx);
            }
            LinkAt::Found(
                LinkTarget::File {
                    path,
                    line,
                    column,
                    is_dir,
                },
                ..,
            ) => {
                self.cancel_pending_link_click();
                self.open_resolved_file_link(path, line, column, is_dir, destination, window, cx);
            }
            LinkAt::Unresolved {
                candidate,
                pending: still_pending,
            } => {
                if !still_pending {
                    self.cancel_pending_link_click();
                    self.report_unresolved_link(&candidate, false, window, cx);
                }
            }
            LinkAt::None => {
                self.cancel_pending_link_click();
            }
        }
    }

    /// Latches the link under a right mouse-down for the context menu.
    ///
    /// Resolving here rather than in the menu builder is what lets the menu
    /// name a real file or URL: the builder runs a turn later, with no event
    /// and no pointer, and asking the grid then would be asking about wherever
    /// the mouse has since gone.
    pub fn record_menu_link(&mut self, col: usize, row: usize, cx: &mut Context<Self>) {
        // The same switch that decides whether a path underlines and whether a
        // click follows one. Without this the menu would go on offering to
        // open links in a pane where link detection is turned off.
        if !cx.global::<Config>().link_url {
            self.links.forget_menu();
            return;
        }
        let target = self.resolve_link_at(col, row, true, true, cx);
        self.links.capture_menu(target);
    }

    /// Drops a latched link, for a right click the application is taking.
    pub fn forget_menu_link(&mut self) {
        self.links.forget_menu();
    }

    /// The path the context menu is about, if it is about one.
    fn menu_link_path(&self) -> Option<&std::path::Path> {
        self.links.menu().and_then(|link| link.path())
    }

    /// The URL the context menu is about, if it is about one.
    fn menu_link_url(&self) -> Option<&str> {
        self.links.menu().and_then(|link| link.url())
    }

    pub fn open_menu_in_browser(
        &mut self,
        destination: WebOpenDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(link) = self.links.menu() else {
            return;
        };
        match link.target() {
            LinkTarget::Url(url) => {
                let url = url.clone();
                self.open_url_with_destination(&url, destination, window, cx);
            }
            LinkTarget::File {
                path,
                line,
                column,
                is_dir,
            } if is_lineless_html_file(path, *line, *column, *is_dir) => {
                cx.emit(OpenHtmlPreviewRequested {
                    host_id: link.host(),
                    path: path.clone(),
                    destination,
                });
            }
            LinkTarget::File { .. } => {}
        }
    }

    pub fn open_menu_link_in_editor(&mut self, cx: &mut Context<Self>) {
        let Some(link) = self.links.menu() else {
            return;
        };
        let LinkTarget::File {
            path,
            line,
            column,
            is_dir,
        } = link.target()
        else {
            return;
        };
        cx.emit(OpenFileRequested {
            host_id: link.host(),
            path: path.clone(),
            line: *line,
            column: *column,
            is_dir: *is_dir,
        });
    }

    pub fn copy_menu_link_url(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.menu_link_url() else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_string()));
    }

    pub fn open_menu_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.links.menu() else {
            return;
        };
        let mode = link.open_mode(cx.global::<Config>().file_open_mode());
        let host_id = link.host();
        self.deliver_file_link(link.target().clone(), host_id, mode, window, cx);
    }

    /// "Open with Default App": the file link under the menu, handed to the
    /// OS association whatever `link_file_open` says "Open" does.
    pub fn open_menu_link_with_default_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The menu only offers this for a local pane; a key binding could
        // still fire it on a remote one, where the path means nothing here.
        if !self.links.menu().is_some_and(|link| link.host().is_local()) {
            return;
        }
        let Some(path) = self.menu_link_path().map(std::path::Path::to_path_buf) else {
            return;
        };
        if let Err(e) = open_file_path(&path) {
            self.warn_file_open_failed(&path, &e, window, cx);
        }
    }

    pub fn reveal_menu_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.links.menu().is_some_and(|link| link.host().is_local()) {
            return;
        };
        let Some(path) = self.menu_link_path().map(std::path::Path::to_path_buf) else {
            return;
        };
        if let Err(e) = reveal_file_path(&path) {
            self.warn_file_open_failed(&path, &e, window, cx);
        }
    }

    pub fn copy_menu_link_path(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.menu_link_path() else {
            return;
        };
        let text = path.to_string_lossy().into_owned();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Hands a resolved file link to whatever the user wants opening files.
    ///
    /// The built-in editor is the default because it is the one place that can
    /// honour `line` and `column`, and the only one that can open a file that
    /// lives on another machine at all — an external command would be handed a
    /// path that means nothing here.
    fn open_file_link(
        &mut self,
        path: std::path::PathBuf,
        line: Option<u32>,
        column: Option<u32>,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let host_id = self.link_host_id();
        let mode = LinkInteraction::file_open_mode(host_id, cx.global::<Config>().file_open_mode());
        self.deliver_file_link(
            LinkTarget::File {
                path,
                line,
                column,
                is_dir,
            },
            host_id,
            mode,
            window,
            cx,
        );
    }

    fn deliver_file_link(
        &mut self,
        target: LinkTarget,
        host_id: lyrel_ui_base::host_ops::HostId,
        mode: LinkFileOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let LinkTarget::File {
            path,
            line,
            column,
            is_dir,
        } = target
        else {
            return;
        };
        let command = cx.global::<Config>().link_file_command.clone();
        // Both external arms have to answer for a failed spawn (#542): a
        // misspelled `link_file_command` or a missing opener used to hit only
        // the log, and the link read as dead — while the path was only ever
        // underlined because it verifiably exists. The built-in editor has
        // its own error path downstream of OpenFileRequested.
        let outcome = match (mode, command) {
            (LinkFileOpen::Command, Some(template)) => {
                run_file_command(&template, &path, line, column)
            }
            (LinkFileOpen::System, _) => open_file_path(&path),
            // Told to run a command, with no command left to run: falling back
            // to the built-in editor beats the click doing nothing.
            (LinkFileOpen::Internal | LinkFileOpen::Command, _) => {
                cx.emit(OpenFileRequested {
                    host_id,
                    path,
                    line,
                    column,
                    is_dir,
                });
                return;
            }
        };
        if let Err(e) = outcome {
            self.warn_file_open_failed(&path, &e, window, cx);
        }
    }

    /// Says why a path-shaped token did not open anything.
    ///
    /// Silence here is what makes the whole feature feel broken: a relative
    /// path measured from somewhere other than this pane's directory looks
    /// exactly like one that works, right up until the click does nothing.
    /// Returns whether the click was spoken for.
    fn report_unresolved_link(
        &mut self,
        candidate: &crate::legacy_terminal::search::FileCandidate,
        pending: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(message) = self.links.unresolved_message(candidate, pending) else {
            return false;
        };
        window.notify_app(
            lyrel_ui_base::notification_history::Notification::info(message).pane(
                self.owner_workspace(),
                self.pane_id,
                self.pane_route().is_local(),
            ),
            cx,
        );
        true
    }

    fn notify_link_info(&self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_app(
            lyrel_ui_base::notification_history::Notification::info(message).pane(
                self.owner_workspace(),
                self.pane_id,
                self.pane_route().is_local(),
            ),
            cx,
        );
    }

    fn open_url_with_destination(
        &self,
        url: &str,
        destination: WebOpenDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use lyrel_protocol::core::web::{WebRoute, classify};

        let loopback = crate::legacy_terminal::loopback::parse_loopback_url(url);
        let normalized = loopback
            .as_ref()
            .map(crate::legacy_terminal::loopback::LoopbackUrl::normalized)
            .unwrap_or_else(|| url.to_string());
        if classify(&normalized) != WebRoute::Load {
            lyrel_ui_base::external_link::open_external_link(
                url,
                lyrel_ui_base::external_link::ExternalLinkSource::Terminal,
                window,
                cx,
            );
            return;
        }

        let plan = self.loopback_plan(cx);
        match destination {
            WebOpenDestination::Browser => {
                if matches!(plan, LoopbackPlan::ForwardOnPane(_))
                    && let Some(loopback) = loopback
                {
                    self.open_pane_loopback_async(loopback, destination, window, cx);
                    return;
                }
                cx.emit(OpenWebPageRequested {
                    address: normalized,
                    destination: WebOpenDestination::Browser,
                });
            }
            WebOpenDestination::SystemBrowser => {
                if matches!(plan, LoopbackPlan::ForwardOnWorkspace(_)) && loopback.is_some() {
                    cx.emit(OpenWebPageRequested {
                        address: normalized,
                        destination: WebOpenDestination::SystemBrowser,
                    });
                    return;
                }
                if matches!(plan, LoopbackPlan::ForwardOnPane(_))
                    && let Some(loopback) = loopback
                {
                    self.open_pane_loopback_async(loopback, destination, window, cx);
                    return;
                }
                cx.open_url(&normalized);
            }
        }
    }

    fn open_pane_loopback_async(
        &self,
        loopback: crate::legacy_terminal::loopback::LoopbackUrl,
        destination: WebOpenDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let route = self.forward_route();
        let forwarder = ensure_loopback_fn(cx);
        let remote_host = loopback.forward_host();
        let remote_port = loopback.port;
        let display_url = loopback.normalized();
        cx.spawn_in(window, async move |this, cx| {
            let result = lyrel_ui_base::host_ops::off_thread(move || {
                forwarder(&route, remote_host, remote_port).map_err(|e| e.to_string())
            })
            .await;
            let Some(result) = result else {
                return;
            };
            let _ = this.update_in(cx, |view, window, cx| match result {
                Ok(local_port) => {
                    let forwarded = loopback.forwarded_url(local_port);
                    match destination {
                        WebOpenDestination::Browser => cx.emit(OpenWebPageRequested {
                            address: forwarded,
                            destination: WebOpenDestination::Browser,
                        }),
                        WebOpenDestination::SystemBrowser => cx.open_url(&forwarded),
                    }
                }
                Err(error) => {
                    log::warn!("failed to forward loopback URL {display_url}: {error}");
                    view.notify_link_info(
                        t_fmt(
                            L10nKey::LoopbackForwardFailed,
                            &[("port", &remote_port.to_string()), ("error", &error)],
                        ),
                        window,
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn sync_link_location(&mut self, cx: &App) {
        if self.is_native_ssh() {
            let host = self.link_host_id();
            let cwd = self
                .terminal
                .agent_session()
                .and_then(|s| s.cwd)
                .or_else(|| self.cwd());
            let home = lyrel_ui_base::desktop_lookups::home_for_host(cx, host);
            self.links.retarget(host, cwd, home, false, true, None);
            return;
        }
        if let Some(distro) = self.local_wsl_distro() {
            let cwd = self
                .terminal
                .agent_session()
                .and_then(|s| s.cwd)
                .or_else(|| self.cwd());
            self.links
                .retarget(self.host_id, cwd, None, false, true, Some(distro));
            return;
        }
        self.links.retarget(
            self.host_id,
            self.effective_host_cwd(),
            self.display_home(cx),
            self.paths_are_local(),
            self.cwd_is_on_host(),
            None,
        );
    }

    pub fn hover_link_at(
        &mut self,
        col: usize,
        row: usize,
        armed: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.holds_presented_grid() {
            let enabled = cx.global::<Config>().link_url;
            let blank = self
                .presented_grid()
                .is_none_or(|grid| grid.is_blank(col, row));
            let result = if !enabled || (!armed && self.frame.alt_screen) || blank {
                LinkAt::None
            } else {
                self.resolve_link_at(col, row, true, true, cx)
            };
            let (found, changed) = self.links.hover_resolved(col, row, armed, result);
            if changed {
                cx.notify();
            }
            return found;
        }
        if let Some(found) = self.links.cached_hover(col, row, armed) {
            return found;
        }
        let alt_screen = self.on_alt_screen();
        if let Some((found, changed)) = self.links.prepare_hover(
            &self.terminal.term,
            col,
            row,
            armed,
            cx.global::<Config>().link_url,
            alt_screen,
        ) {
            if changed {
                cx.notify();
            }
            return found;
        }
        self.sync_link_location(cx);
        let (found, changed) =
            self.links
                .resolve_hover(&self.terminal.term, col, row, armed, true, |host, cwd| {
                    scm_snapshot::repo_root_for(cx, host, cwd)
                });
        self.request_link_work(cx);
        self.flush_link_probes(cx);
        if changed {
            cx.notify();
        }
        found
    }

    pub fn refresh_link_hover(&mut self, armed: bool, cx: &mut Context<Self>) -> bool {
        let Some((col, row)) = self.links.refresh_cell(armed, false) else {
            return false;
        };
        self.hover_link_at(col, row, armed, cx)
    }

    fn recompute_link_hover(&mut self, cx: &mut Context<Self>) -> bool {
        let armed = self.links.modifier_down();
        let Some((col, row)) = self.links.refresh_cell(armed, true) else {
            return false;
        };
        self.hover_link_at(col, row, armed, cx)
    }

    pub fn link_modifier_down(&self) -> bool {
        self.links.modifier_down()
    }

    pub fn clear_hovered_link(&mut self, cx: &mut Context<Self>) {
        if self.links.clear_hover() {
            cx.notify();
        }
    }

    fn resolve_link_at(
        &mut self,
        col: usize,
        row: usize,
        include_files: bool,
        include_loopback: bool,
        cx: &mut Context<Self>,
    ) -> LinkAt {
        self.sync_link_location(cx);
        let result = if self.holds_presented_grid() {
            let Some(geom) = self.cell_geom else {
                return LinkAt::None;
            };
            let offset = self
                .grid_snap
                .as_ref()
                .map_or(0, |snap| snap.display_offset);
            let grid = if let Some(reading) = self.selection_scroll.reading.as_ref() {
                crate::legacy_terminal::presentation::PresentedGrid::reading(reading)
            } else {
                crate::legacy_terminal::presentation::PresentedGrid::new(&self.grid_buf, geom.cols, offset)
            };
            self.links.resolve_line(
                grid.link_line(col, row),
                include_files,
                include_loopback,
                |host, cwd| scm_snapshot::repo_root_for(cx, host, cwd),
                |points| grid.row_runs(points),
            )
        } else {
            self.links.resolve(
                &self.terminal.term,
                col,
                row,
                include_files,
                include_loopback,
                |host, cwd| scm_snapshot::repo_root_for(cx, host, cwd),
            )
        };
        self.request_link_work(cx);
        self.flush_link_probes(cx);
        result
    }

    fn request_link_work(&mut self, cx: &mut Context<Self>) {
        if !self.links.wants_root() {
            return;
        }
        // Do not mark work in flight until there is a Host to carry it.
        let Some(host) = self.link_host(cx) else {
            return;
        };
        if let Some((epoch, cwd)) = self.links.request_root() {
            lyrel_ui_base::host_ops::HostOps::run(
                host,
                cx,
                move |h| h.repo_root(&cwd).ok().flatten(),
                move |view, root, cx| {
                    view.sync_link_location(cx);
                    if view.links.land_root(epoch, root) {
                        view.recompute_link_hover(cx);
                        view.schedule_pending_link_click(cx);
                    }
                },
            );
        }
    }

    fn flush_link_probes(&mut self, cx: &mut Context<Self>) {
        if !self.links.uses_async_probes() {
            return;
        }
        let Some(host) = self.link_host(cx) else {
            return;
        };
        let (epoch, wanted) = self.links.take_probes();
        if wanted.is_empty() {
            return;
        }
        lyrel_ui_base::host_ops::HostOps::run(
            host,
            cx,
            move |h| {
                use crate::legacy_terminal::link_probe::Existence;
                wanted
                    .into_iter()
                    .map(|path| {
                        let existence = match h.stat(&path) {
                            Ok(meta) if meta.is_dir => Existence::Dir,
                            Ok(_) => Existence::File,
                            Err(_) => Existence::Missing,
                        };
                        (path, existence)
                    })
                    .collect::<Vec<_>>()
            },
            move |view, answers, cx| {
                view.sync_link_location(cx);
                if view.links.land_probes(epoch, answers) {
                    view.recompute_link_hover(cx);
                    view.schedule_pending_link_click(cx);
                }
            },
        );
    }

    /// The captured link is more specific than the pane commands below it.
    pub fn append_link_menu(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        if let Some(link) = self.links.menu() {
            match link.target() {
                LinkTarget::File {
                    path,
                    line,
                    column,
                    is_dir,
                } => {
                    let local = link.host().is_local();
                    let reveal = reveal_label();
                    let label = link_menu_label(path);
                    if is_lineless_html_file(path, *line, *column, *is_dir) {
                        let (click_hint, shift_click_hint) = url_click_hints(cx);
                        return menu
                            .min_w(px(240.))
                            .action_context(self.focus_handle.clone())
                            .label(label)
                            .menu_element(
                                Box::new(OpenLinkInBrowser),
                                menu_row_with_text_hint(
                                    t(L10nKey::PanelOpenInBrowser),
                                    Some(click_hint),
                                ),
                            )
                            .menu_element(
                                Box::new(OpenLinkInSystemBrowser),
                                menu_row_with_text_hint(
                                    t(L10nKey::BrowserOpenExternal),
                                    Some(shift_click_hint),
                                ),
                            )
                            .menu(t(L10nKey::AppMenuOpenInEditor), Box::new(OpenLinkInEditor))
                            .when(local, |menu| {
                                menu.menu(t(reveal), Box::new(RevealLinkUnderPointer))
                            })
                            .menu(
                                t(L10nKey::AppMenuCopyLinkPath),
                                Box::new(CopyLinkPathUnderPointer),
                            )
                            .separator();
                    }
                    let default_app =
                        offers_default_app_open(local, cx.global::<Config>().file_open_mode());
                    return menu
                        .min_w(px(220.))
                        .action_context(self.focus_handle.clone())
                        .label(label)
                        .menu(t(L10nKey::AppMenuOpenLink), Box::new(OpenLinkUnderPointer))
                        .when(default_app, |menu| {
                            menu.menu(
                                t(L10nKey::AppMenuOpenLinkWithDefaultApp),
                                Box::new(OpenLinkWithDefaultApp),
                            )
                        })
                        // A file on another machine has no folder here to
                        // show it in, and naming this one's would show
                        // whatever it happens to keep at that path.
                        .menu_element_with_disabled(
                            Box::new(RevealLinkUnderPointer),
                            !local,
                            menu_row_with_hint(t(reveal), None),
                        )
                        .menu(
                            t(L10nKey::AppMenuCopyLinkPath),
                            Box::new(CopyLinkPathUnderPointer),
                        )
                        .separator();
                }
                LinkTarget::Url(_) => {
                    let (click_hint, shift_click_hint) = url_click_hints(cx);
                    return menu
                        .min_w(px(240.))
                        .action_context(self.focus_handle.clone())
                        .menu_element(
                            Box::new(OpenLinkInBrowser),
                            menu_row_with_text_hint(
                                t(L10nKey::PanelOpenInBrowser),
                                Some(click_hint),
                            ),
                        )
                        .menu_element(
                            Box::new(OpenLinkInSystemBrowser),
                            menu_row_with_text_hint(
                                t(L10nKey::BrowserOpenExternal),
                                Some(shift_click_hint),
                            ),
                        )
                        .menu(
                            t(L10nKey::AppMenuCopyLink),
                            Box::new(CopyLinkUrlUnderPointer),
                        )
                        .separator();
                }
            }
        }
        menu
    }
}

fn reveal_label() -> L10nKey {
    match cfg!(target_os = "macos") {
        true => L10nKey::AppMenuRevealInFinder,
        false => L10nKey::AppMenuRevealInFolder,
    }
}

fn is_lineless_html_file(
    path: &std::path::Path,
    line: Option<u32>,
    column: Option<u32>,
    is_dir: bool,
) -> bool {
    !is_dir
        && line.is_none()
        && column.is_none()
        && lyrel_protocol::core::web::is_html_preview_path(path)
}

fn url_click_hints(cx: &App) -> (&'static str, &'static str) {
    match cx.platform_info().os {
        gpui_kit::OperatingSystem::Mac => ("Cmd+Click", "Cmd+Shift+Click"),
        _ => ("Ctrl+Click", "Ctrl+Shift+Click"),
    }
}

/// The header the link section of the context menu wears: the file's own
/// name, so a menu opened over a long path says which one it is about without
/// making the menu as wide as the path.
fn link_menu_label(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Whether a file link's menu offers "Open with Default App" beside "Open".
///
/// Only for a file on this machine: the OS opener is handed a local path, and
/// a remote pane's path names nothing here — or worse, this machine's copy.
/// And not when "Open" already goes to the OS association, where the two rows
/// would do the same thing.
fn offers_default_app_open(host_is_local: bool, open_mode: LinkFileOpen) -> bool {
    host_is_local && open_mode != LinkFileOpen::System
}

fn run_file_command(
    template: &str,
    path: &std::path::Path,
    line: Option<u32>,
    column: Option<u32>,
) -> std::io::Result<()> {
    let argv = expand_file_command_template(template, path, line, column);
    let Some((program, args)) = argv.split_first() else {
        // Sanitize maps a blank template to None, so the only way here is a
        // template whose tokens all expand to nothing (a lone `{line}` on a
        // link with no line number). Still a config error worth reporting.
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "link_file_command expanded to nothing",
        ));
    };
    std::process::Command::new(program).args(args).spawn()?;
    Ok(())
}

fn expand_file_command_template(
    template: &str,
    path: &std::path::Path,
    line: Option<u32>,
    column: Option<u32>,
) -> Vec<String> {
    let path = path.to_string_lossy();
    template
        .split_whitespace()
        .filter_map(|token| expand_file_command_token(token, &path, line, column))
        .collect()
}

fn expand_file_command_token(
    token: &str,
    path: &str,
    line: Option<u32>,
    column: Option<u32>,
) -> Option<String> {
    let mut out = String::with_capacity(token.len());
    let mut rest = token;
    while let Some(open) = rest.find('{') {
        let Some(close_rel) = rest[open..].find('}') else {
            break;
        };
        let close = open + close_rel;
        out.push_str(&rest[..open]);
        let value = match &rest[open + 1..close] {
            "path" => Some(path.to_string()),
            "line" => line.map(|l| l.to_string()),
            "column" => column.map(|c| c.to_string()),
            other => Some(format!("{{{other}}}")),
        };
        out.push_str(&value?);
        rest = &rest[close + 1..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod consumer_tests;
