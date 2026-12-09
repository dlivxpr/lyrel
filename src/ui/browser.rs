//! Native Side Panel Browser view backed by `WebView2` (Windows) and
//! `WKWebView` (macOS), enforcing strict URL scheme policy, loopback
//! `RouteGuard`, Host-backed HTML preview, and explicit screenshot + feedback
//! sharing back to the active terminal/agent.

pub(crate) mod html_preview;
pub(crate) mod policy;
pub(crate) mod route;
pub(crate) mod surface;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Bounds, Context, ElementId, Entity, FontWeight,
    InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Render,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window, canvas, div,
    prelude::FluentBuilder as _, px,
};
use lyrel_foundation::core::config::DocumentLayout;
use lyrel_foundation::host::HostId;
use lyrel_ui_base::i18n::{L10nKey, current_language_code, t};

use crate::ui::tab_sidebar::RESIZE_HANDLE_WIDTH;
use crate::ui::window_chrome::{glyph_dock, glyph_fill, switch_cell, switch_ink, switch_track};

pub(crate) use html_preview::{HtmlPreviewMount, HtmlPreviewService};
pub(crate) use route::BrowserSiteData;
pub(crate) use surface::{
    BrowserCommand, BrowserEvent, BrowserParentWindow, BrowserSurfaceHost, PageDiagnosticEvent,
    PickedElement, RouteGuard,
};

static NEXT_CAPTURE_REQUEST: AtomicU64 = AtomicU64::new(1);

/// Callback invoked when the user explicitly shares a captured page screenshot
/// (and optional annotation note) back to the active terminal / coding agent.
pub(crate) type ShareFeedbackHandler = Arc<dyn Fn(String, &mut gpui_kit::App) + Send + Sync>;

/// Live GPUI view owning one native `BrowserSurfaceHost` (`WebView2` / `WKWebView`),
/// toolbar chrome, address input, diagnostics log, and screenshot share composer.
pub(crate) struct BrowserView {
    host_id: HostId,
    host_label: String,
    has_page: bool,
    column_open: bool,
    overlay_occluded: bool,
    pages: Vec<(String, String)>,
    active_page: usize,
    url: String,
    title: String,
    can_back: bool,
    can_forward: bool,
    zoom_pct: u16,
    route_guard: RouteGuard,
    address_input: Entity<InputState>,
    feedback_input: Entity<InputState>,
    find_input: Entity<InputState>,
    _address_sub: Subscription,
    _find_sub: Subscription,
    surface: Rc<RefCell<Option<BrowserSurfaceHost>>>,
    events_tx: smol::channel::Sender<BrowserEvent>,
    events_rx: Option<smol::channel::Receiver<BrowserEvent>>,
    last_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    status_message: Option<String>,
    diagnostics: Vec<PageDiagnosticEvent>,
    show_diagnostics: bool,
    find_open: bool,
    find_match_case: bool,
    find_result: Option<(usize, usize)>,
    last_picked: Option<PickedElement>,
    pending_capture_png: Option<Vec<u8>>,
    show_share_composer: bool,
    element_picker_active: bool,
    use_test_surface: bool,
    html_mount: Option<HtmlPreviewMount>,
    on_share: Option<ShareFeedbackHandler>,
}

impl BrowserView {
    pub(crate) fn new(
        host_id: HostId,
        initial_url: String,
        title: Option<String>,
        route_guard: RouteGuard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_url = match policy::classify(&initial_url) {
            policy::Route::Load => initial_url,
            policy::Route::Blank => "about:blank".to_string(),
            policy::Route::Deny => {
                policy::complete_typed(&initial_url).unwrap_or_else(|| "about:blank".to_string())
            }
        };
        let has_page = cfg!(test) || initial_url != "about:blank";
        let address_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("https://…");
            if initial_url != "about:blank" {
                input.set_value(initial_url.clone(), window, cx);
            }
            input
        });
        let feedback_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional annotation to send with screenshot to terminal/agent...")
        });
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in page…"));
        let address_sub =
            cx.subscribe_in(&address_input, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = input.read(cx).value().to_string();
                    this.navigate_typed(&raw, window, cx);
                }
            });
        let find_sub = cx.subscribe(&find_input, |this, input, event, cx| match event {
            InputEvent::Change => {
                let q = input.read(cx).value().to_string();
                if q.is_empty() {
                    this.find_result = None;
                    this.send_command(BrowserCommand::StopFind);
                } else {
                    let mc = this.find_match_case;
                    this.send_command(BrowserCommand::Find {
                        query: q,
                        forward: true,
                        match_case: mc,
                    });
                }
                cx.notify();
            }
            InputEvent::PressEnter { secondary, .. } => {
                let q = input.read(cx).value().to_string();
                if !q.is_empty() {
                    let mc = this.find_match_case;
                    this.send_command(BrowserCommand::Find {
                        query: q,
                        forward: !*secondary,
                        match_case: mc,
                    });
                }
            }
            _ => {}
        });
        let (events_tx, events_rx) = smol::channel::unbounded();
        let initial_title = title.unwrap_or_else(|| initial_url.clone());
        let pages = if has_page {
            vec![(initial_url.clone(), initial_title.clone())]
        } else {
            Vec::new()
        };

        Self {
            host_id,
            host_label: if current_language_code() == "zh-CN" {
                "本机".to_string()
            } else {
                "Local".to_string()
            },
            has_page,
            column_open: has_page,
            overlay_occluded: false,
            pages,
            active_page: 0,
            url: initial_url,
            title: initial_title,
            can_back: false,
            can_forward: false,
            zoom_pct: 100,
            route_guard,
            address_input,
            feedback_input,
            find_input,
            _address_sub: address_sub,
            _find_sub: find_sub,
            surface: Rc::new(RefCell::new(None)),
            events_tx,
            events_rx: Some(events_rx),
            last_bounds: Rc::new(RefCell::new(None)),
            status_message: None,
            diagnostics: Vec::new(),
            show_diagnostics: false,
            find_open: false,
            find_match_case: false,
            find_result: None,
            last_picked: None,
            pending_capture_png: None,
            show_share_composer: false,
            element_picker_active: false,
            use_test_surface: cfg!(test),
            html_mount: None,
            on_share: None,
        }
    }

    pub(crate) fn set_share_handler(&mut self, handler: ShareFeedbackHandler) {
        self.on_share = Some(handler);
    }

    /// Attaches the HTML Preview mount backing the current page and reveals
    /// the workspace file path in the address bar instead of the internal
    /// `/p/<token>/...` URL (ADR-0002).
    pub(crate) fn set_html_mount(
        &mut self,
        mount: HtmlPreviewMount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(display) = mount.display_path_for_url(&self.url) {
            self.address_input.update(cx, |input, cx| {
                input.set_value(display, window, cx);
            });
        }
        self.html_mount = Some(mount);
    }

    /// Translates an internal preview URL into its workspace display path;
    /// any other URL passes through unchanged.
    fn display_url(&self, url: &str) -> String {
        self.html_mount
            .as_ref()
            .and_then(|mount| mount.display_path_for_url(url))
            .unwrap_or_else(|| url.to_string())
    }

    /// Drops the HTML Preview mount as soon as the active page navigates away
    /// from the mount's loopback URL (ADR-0002 navigation-away unmount).
    fn unmount_html_if_left(&mut self, url: &str) {
        if self
            .html_mount
            .as_ref()
            .is_some_and(|mount| mount.display_path_for_url(url).is_none())
        {
            self.html_mount = None;
        }
    }

    pub(crate) fn set_surface_visible(&self, visible: bool) {
        if let Some(host) = self.surface.borrow_mut().as_mut() {
            host.set_visible(
                visible && self.has_page && self.column_open && !self.overlay_occluded,
            );
        }
    }

    pub(crate) fn is_column_visible(&self) -> bool {
        self.has_page && self.column_open
    }

    pub(crate) fn set_column_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if self.column_open != open {
            self.column_open = open;
            if !open && let Some(host) = self.surface.borrow_mut().as_mut() {
                host.set_visible(false);
            }
            cx.notify();
        }
    }

    pub(crate) fn set_host_label(&mut self, label: String) {
        self.host_label = label;
    }

    pub(crate) fn set_overlay_occluded(&mut self, occluded: bool, cx: &mut Context<Self>) {
        if self.overlay_occluded != occluded {
            self.overlay_occluded = occluded;
            if occluded && let Some(host) = self.surface.borrow_mut().as_mut() {
                host.set_visible(false);
            }
            cx.notify();
        }
    }

    pub(crate) fn open_new_blank_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.has_page = true;
        self.column_open = true;
        self.pages
            .push(("about:blank".into(), "about:blank".into()));
        self.active_page = self.pages.len() - 1;
        self.url = "about:blank".into();
        self.title = "about:blank".into();
        self.address_input.update(cx, |inp, cx| {
            inp.set_value("about:blank".to_string(), window, cx);
            inp.focus(window, cx);
        });
        self.send_command(BrowserCommand::Navigate {
            url: "about:blank".into(),
        });
        cx.notify();
    }

    pub(crate) fn close_page_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.pages.len() {
            return;
        }
        if self.pages.len() > 1 {
            self.pages.remove(ix);
            if self.active_page >= self.pages.len() {
                self.active_page = self.pages.len() - 1;
            } else if ix < self.active_page {
                self.active_page -= 1;
            }
            let (next_url, next_title) = self.pages[self.active_page].clone();
            self.title = next_title;
            self.navigate_typed(&next_url, window, cx);
        } else {
            if let Some(host) = self.surface.borrow_mut().as_mut() {
                host.set_visible(false);
            }
            self.pages.clear();
            self.active_page = 0;
            self.has_page = false;
            self.column_open = false;
            // The last page is gone: release its HTML Preview mount (ADR-0002).
            self.html_mount = None;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub(crate) fn current_url(&self) -> &str {
        &self.url
    }

    pub(crate) fn navigate_typed(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(completed) = policy::complete_typed(raw) else {
            self.status_message = Some(format!("Blocked URL scheme: {raw}"));
            cx.notify();
            return;
        };
        if !self.route_guard.allows(&completed) {
            self.status_message = Some(format!("Blocked unverified loopback route: {completed}"));
            cx.notify();
            return;
        }
        self.has_page = true;
        self.column_open = true;
        self.url = completed.clone();
        if self.pages.is_empty() {
            self.pages.push((completed.clone(), completed.clone()));
            self.active_page = 0;
        } else if let Some(slot) = self.pages.get_mut(self.active_page) {
            slot.0 = completed.clone();
        }
        self.status_message = None;
        let shown = self.display_url(&completed);
        self.address_input.update(cx, |input, cx| {
            input.set_value(shown, window, cx);
        });
        self.send_command(BrowserCommand::Navigate { url: completed });
        cx.notify();
    }

    pub(crate) fn send_command(&mut self, command: BrowserCommand) {
        if let Some(host) = self.surface.borrow_mut().as_mut()
            && let Err(err) = host.command(command)
        {
            self.status_message = Some(err.to_string());
        }
    }

    pub(crate) fn request_capture(&mut self, cx: &mut Context<Self>) {
        let request = NEXT_CAPTURE_REQUEST.fetch_add(1, Ordering::Relaxed);
        self.show_share_composer = true;
        self.status_message = Some("Capturing page screenshot...".into());
        self.send_command(BrowserCommand::Capture { request });
        cx.notify();
    }

    pub(crate) fn share_captured_feedback(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let note = self.feedback_input.read(cx).value().trim().to_string();
        let mut message_parts = Vec::new();
        if let Some(png) = self.pending_capture_png.take() {
            let staging_dir = std::env::temp_dir().join("lyrel-browser-captures");
            if let Ok(()) = create_capture_dir(&staging_dir) {
                let filename = format!("capture-{}.png", uuid::Uuid::new_v4());
                let path = staging_dir.join(filename);
                if write_capture_file(&path, &png).is_ok() {
                    message_parts.push(path.to_string_lossy().into_owned());
                }
            }
        }
        if let Some(picked) = &self.last_picked {
            message_parts.push(format!("[element {} `{}`]", picked.tag, picked.selector));
        }
        if !note.is_empty() {
            message_parts.push(note);
        } else if message_parts.is_empty() {
            message_parts.push(self.url.clone());
        }
        let payload = message_parts.join(" ");
        if let Some(handler) = &self.on_share {
            handler(payload, cx);
        }
        self.feedback_input.update(cx, |input, cx| {
            input.set_value(String::new(), window, cx);
        });
        self.show_share_composer = false;
        self.status_message = Some("Shared page context to terminal".into());
        cx.notify();
    }

    fn ensure_event_loop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rx) = self.events_rx.take() else {
            return;
        };
        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                while let Ok(event) = rx.recv().await {
                    if weak
                        .update_in(cx, |this, window, cx| {
                            this.handle_surface_event(event, window, cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
    }

    fn handle_surface_event(
        &mut self,
        event: BrowserEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BrowserEvent::Ready => {
                self.status_message = None;
            }
            BrowserEvent::Navigated {
                url,
                can_back,
                can_forward,
            } => {
                self.unmount_html_if_left(&url);
                self.url = url.clone();
                self.can_back = can_back;
                self.can_forward = can_forward;
                if let Some(slot) = self.pages.get_mut(self.active_page) {
                    slot.0 = url.clone();
                }
                let shown = self.display_url(&url);
                self.address_input.update(cx, |input, cx| {
                    input.set_value(shown, window, cx);
                });
            }
            BrowserEvent::TitleChanged { title } => {
                if !title.trim().is_empty() {
                    if let Some(slot) = self.pages.get_mut(self.active_page) {
                        slot.1 = title.clone();
                    }
                    self.title = title;
                }
            }
            BrowserEvent::ZoomChanged { factor_pct } => {
                self.zoom_pct = factor_pct;
            }
            BrowserEvent::Diagnostic(diag) => {
                if self.diagnostics.len() >= 64 {
                    self.diagnostics.remove(0);
                }
                self.diagnostics.push(diag);
            }
            BrowserEvent::ElementPicked(picked) => {
                self.element_picker_active = false;
                self.status_message =
                    Some(format!("Picked <{}> ({})", picked.tag, picked.selector));
                self.last_picked = Some(picked);
            }
            BrowserEvent::ElementPickerCancelled => {
                self.element_picker_active = false;
            }
            BrowserEvent::Captured { png, .. } => {
                self.pending_capture_png = Some(png);
                self.show_share_composer = true;
                self.status_message = Some("Screenshot ready — add a note or click Send".into());
            }
            BrowserEvent::CaptureFailed { message, .. } => {
                self.status_message = Some(format!("Capture failed: {message}"));
            }
            BrowserEvent::NewWindow { url } => {
                self.pages.push((url.clone(), url.clone()));
                self.active_page = self.pages.len() - 1;
                self.navigate_typed(&url, window, cx);
            }
            BrowserEvent::LoadFailed { url, message } => {
                self.status_message = Some(format!("Failed to load {url}: {message}"));
            }
            BrowserEvent::RouteBlocked { url } => {
                self.status_message = Some(format!("Route guard blocked {url}"));
            }
            BrowserEvent::Blocked { reason } => {
                self.status_message = Some(format!("Blocked: {reason}"));
            }
            BrowserEvent::Failed { message } => {
                self.status_message = Some(format!("Surface error: {message}"));
            }
            BrowserEvent::Closed => {
                self.surface.borrow_mut().take();
            }
            BrowserEvent::FindResult { active, total } => {
                self.find_result = Some((active, total));
            }
        }
        cx.notify();
    }
}

fn create_capture_dir(dir: &std::path::Path) -> std::io::Result<()> {
    // Capture staging always targets `std::env::temp_dir()` on the client host.
    let dir = dir.to_path_buf();
    crate::ui::off_ui_thread(move || {
        let host = lyrel_host::local::shared();
        host.create_dir(&dir, true)
    })
}

fn write_capture_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let path = path.to_path_buf();
    let bytes = bytes.to_vec();
    crate::ui::off_ui_thread(move || {
        let host = lyrel_host::local::shared();
        host.write_file(&path, &bytes).map(|_| ())
    })
}

/// Renders the Right Panel `浏览器` Page List matching `main` (`+ 新建页面` header +
/// selectable open-page cards with title, URL subtitle, and `×` close button, or
/// the `暂无页面` empty state).
pub(crate) fn render_browser_page_list(entity: &Entity<BrowserView>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let hover_bg = theme.muted.opacity(0.55);
    let selected_bg = theme.sidebar_accent;
    let (has_page, column_open, active_page, pages) = {
        let b = entity.read(cx);
        (b.has_page, b.column_open, b.active_page, b.pages.clone())
    };
    let ent_new = entity.clone();

    let header = h_flex()
        .w_full()
        .h(px(34.))
        .px_3()
        .items_center()
        .justify_end()
        .child(
            h_flex()
                .id("browser-new-page-btn")
                .px_2()
                .py_1()
                .gap_1()
                .items_center()
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .text_color(theme.foreground)
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    ent_new.update(cx, |this, cx| {
                        this.open_new_blank_page(window, cx);
                    });
                })
                .child(
                    Icon::empty()
                        .path("icons/plus.svg")
                        .size(px(12.))
                        .text_color(theme.foreground),
                )
                .child(t(L10nKey::BrowserListNew)),
        );

    if !has_page || pages.is_empty() {
        return v_flex()
            .id("browser-empty-panel")
            .size_full()
            .child(header)
            .child(
                v_flex()
                    .px_3p5()
                    .pt_2()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(t(L10nKey::BrowserListEmpty)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t(L10nKey::BrowserListEmptyHint)),
                    ),
            )
            .into_any_element();
    }

    let mut list = v_flex()
        .id("browser-page-list")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px_2()
        .py_1()
        .gap_1();

    for (ix, (p_url, p_title)) in pages.into_iter().enumerate() {
        let is_selected = column_open && ix == active_page;
        let display_title = if p_title.trim().is_empty() {
            p_url.clone()
        } else {
            p_title.clone()
        };
        let display_path = entity.read(cx).display_url(&p_url);
        let ent_sel = entity.clone();
        let ent_close = entity.clone();
        let nav_url = p_url.clone();
        list = list.child(
            h_flex()
                .id(ElementId::Name(SharedString::from(format!(
                    "browser-page-item-{ix}"
                ))))
                .flex_none()
                .w_full()
                .px_3()
                .py_2()
                .gap_2()
                .items_center()
                .rounded_lg()
                .cursor_pointer()
                .when(is_selected, |d| d.bg(selected_bg))
                .when(!is_selected, |d| d.hover(move |s| s.bg(hover_bg)))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    ent_sel.update(cx, |this, cx| {
                        this.column_open = true;
                        if this.active_page != ix {
                            this.active_page = ix;
                            this.title = display_title.clone();
                            this.navigate_typed(&nav_url, window, cx);
                        } else {
                            cx.notify();
                        }
                    });
                })
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .truncate()
                                .child(if p_title.trim().is_empty() {
                                    p_url.clone()
                                } else {
                                    p_title
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(display_path),
                        ),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "browser-page-close-{ix}"
                        ))))
                        .flex_none()
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .text_color(theme.muted_foreground)
                        .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                            cx.stop_propagation();
                            ent_close.update(cx, |this, cx| {
                                this.close_page_at(ix, window, cx);
                            });
                        })
                        .child(Icon::new(IconName::Close).xsmall()),
                ),
        );
    }

    v_flex()
        .id("browser-right-panel")
        .size_full()
        .child(header)
        .child(list)
        .into_any_element()
}

/// Renders the workspace `BrowserColumn` (`Dock` beside the terminal or `Fill`
/// full-canvas, matching `main`'s `BrowserColumn` 1:1).
pub(crate) fn render_browser_column(
    entity: &Entity<BrowserView>,
    layout: DocumentLayout,
    dock_width_px: Option<f32>,
    on_set_layout: Rc<dyn Fn(DocumentLayout, &mut Window, &mut App)>,
    on_return_to_terminal: Rc<dyn Fn(&mut Window, &mut App)>,
    on_close_column: Rc<dyn Fn(&mut Window, &mut App)>,
    on_resize_start: Rc<dyn Fn(f32, &mut Window, &mut App)>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let is_zh = current_language_code() == "zh-CN";
    let is_dock = layout == DocumentLayout::Dock;
    let (host_label, page_title) = {
        let b = entity.read(cx);
        let t_str = if b.title.trim().is_empty() {
            b.url.clone()
        } else {
            b.title.clone()
        };
        (b.host_label.clone(), t_str)
    };

    let on_dock = on_set_layout.clone();
    let on_fill = on_set_layout;
    let layout_switch = switch_track("browser-layout-switch", cx)
        .child(switch_cell(
            "browser-layout-dock",
            is_dock,
            t(L10nKey::DocumentDock).into(),
            glyph_dock(switch_ink(is_dock, cx)),
            move |window, cx| on_dock(DocumentLayout::Dock, window, cx),
            cx,
        ))
        .child(switch_cell(
            "browser-layout-fill",
            !is_dock,
            t(L10nKey::DocumentFill).into(),
            glyph_fill(switch_ink(!is_dock, cx)),
            move |window, cx| on_fill(DocumentLayout::Fill, window, cx),
            cx,
        ));

    let mut header = h_flex()
        .id("browser-column-header")
        .flex_none()
        .h(px(36.))
        .px_3()
        .gap_2()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_1p5()
                .items_center()
                .text_xs()
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(host_label),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground.opacity(0.6))
                        .child("·"),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(page_title),
                ),
        );

    let mut right_controls = h_flex().flex_none().gap_1p5().items_center();
    if !is_dock {
        right_controls = right_controls.child(
            Button::new("browser-return-terminal")
                .ghost()
                .xsmall()
                .icon(Icon::empty().path("icons/terminal.svg").size(px(13.)))
                .tooltip(if is_zh {
                    "返回终端 (Dock)"
                } else {
                    "Return to Terminal"
                })
                .on_click(move |_, window, cx| on_return_to_terminal(window, cx)),
        );
    }
    right_controls = right_controls.child(layout_switch).child(
        Button::new("browser-close-column")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close).xsmall())
            .tooltip(t(L10nKey::Close))
            .on_click(move |_, window, cx| on_close_column(window, cx)),
    );
    header = header.child(right_controls);

    let resize_handle = is_dock.then(|| {
        div()
            .id("browser-column-resize")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(-RESIZE_HANDLE_WIDTH / 2.))
            .w(px(RESIZE_HANDLE_WIDTH))
            .cursor_col_resize()
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                on_resize_start(event.position.x.as_f32(), window, cx);
                cx.stop_propagation();
            })
    });

    let mut shell = v_flex()
        .id("browser-column")
        .test_support()
        .relative()
        .bg(theme.background)
        .when(is_dock, |d| {
            let d = d
                .h_full()
                .min_w(px(320.))
                .border_l_1()
                .border_color(theme.sidebar_border);
            if let Some(w) = dock_width_px {
                d.flex_none().w(px(w.max(320.)))
            } else {
                d.flex_1()
            }
        })
        .when(!is_dock, |d| d.absolute().inset_0().occlude())
        .child(header)
        .child(div().flex_1().min_w_0().min_h_0().child(entity.clone()));

    if let Some(handle) = resize_handle {
        shell = shell.child(handle);
    }

    shell.into_any_element()
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_event_loop(window, cx);
        let theme = cx.theme();
        let hover_bg = theme.muted.opacity(0.6);
        let is_zh = current_language_code() == "zh-CN";

        if !self.has_page {
            return div().size_full().into_any_element();
        }

        let open_ext_url = self.url.clone();
        let ent_menu = cx.entity().clone();
        let zoom_pct = self.zoom_pct;

        let toolbar = h_flex()
            .w_full()
            .h(px(36.))
            .items_center()
            .gap_1p5()
            .px_2p5()
            .border_b_1()
            .border_color(theme.border)
            .child(
                Button::new("browser-back")
                    .ghost()
                    .xsmall()
                    .disabled(!self.can_back)
                    .icon(Icon::empty().path("icons/arrow-left.svg").size(px(13.)))
                    .tooltip(if is_zh { "后退" } else { "Back" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send_command(BrowserCommand::Back);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("browser-forward")
                    .ghost()
                    .xsmall()
                    .disabled(!self.can_forward)
                    .icon(Icon::empty().path("icons/arrow-right.svg").size(px(13.)))
                    .tooltip(if is_zh { "前进" } else { "Forward" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send_command(BrowserCommand::Forward);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("browser-reload")
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path("icons/refresh-cw.svg").size(px(13.)))
                    .tooltip(if is_zh { "重新加载" } else { "Reload" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.send_command(BrowserCommand::Reload);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .child(Input::new(&self.address_input).xsmall().cleanable(true)),
            )
            .child(
                Button::new("browser-open-ext")
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path("icons/external-link.svg").size(px(13.)))
                    .tooltip(if is_zh {
                        "在系统浏览器中打开"
                    } else {
                        "Open in System Browser"
                    })
                    .on_click(move |_, _, cx| {
                        if open_ext_url != "about:blank" {
                            cx.open_url(&open_ext_url);
                        }
                    }),
            )
            .child(
                div()
                    .id("browser-picker")
                    .size(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_xs()
                    .when(self.element_picker_active, |d| {
                        d.bg(theme.primary).text_color(theme.primary_foreground)
                    })
                    .when(!self.element_picker_active, |d| {
                        d.text_color(theme.muted_foreground)
                            .hover(move |s| s.bg(hover_bg))
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.element_picker_active = !this.element_picker_active;
                            let active = this.element_picker_active;
                            this.send_command(BrowserCommand::SetElementPicker { active });
                            cx.notify();
                        }),
                    )
                    .child("⌖"),
            )
            .child(
                div()
                    .id("browser-diagnostics-toggle")
                    .px_1p5()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_xs()
                    .when(self.show_diagnostics, |d| d.bg(theme.muted))
                    .text_color(if self.diagnostics.is_empty() {
                        theme.muted_foreground
                    } else {
                        theme.warning
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.show_diagnostics = !this.show_diagnostics;
                            cx.notify();
                        }),
                    )
                    .child(if self.diagnostics.is_empty() {
                        "🐞".to_string()
                    } else {
                        format!("🐞 {}", self.diagnostics.len())
                    }),
            )
            .child(
                Button::new("browser-more-menu")
                    .ghost()
                    .xsmall()
                    .icon(Icon::empty().path("icons/ellipsis.svg").size(px(13.)))
                    .tooltip(if is_zh { "更多" } else { "More" })
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _w, _cx| {
                        let e_find = ent_menu.clone();
                        let e_cap = ent_menu.clone();
                        let e_zin = ent_menu.clone();
                        let e_zout = ent_menu.clone();
                        let e_zrst = ent_menu.clone();
                        let e_copy = ent_menu.clone();
                        let e_dev = ent_menu.clone();
                        menu.min_w(px(180.))
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "页内查找…"
                                } else {
                                    "Find in Page…"
                                })
                                .on_click(move |_, window, cx| {
                                    e_find.update(cx, |this, cx| {
                                        this.find_open = !this.find_open;
                                        if this.find_open {
                                            this.find_input.update(cx, |i, cx| i.focus(window, cx));
                                        } else {
                                            this.find_result = None;
                                            this.send_command(BrowserCommand::StopFind);
                                        }
                                        cx.notify();
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "截图并发送到终端"
                                } else {
                                    "Capture Screenshot to Terminal"
                                })
                                .on_click(move |_, _, cx| {
                                    e_cap.update(cx, |this, cx| {
                                        this.request_capture(cx);
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "复制页面链接"
                                } else {
                                    "Copy Page URL"
                                })
                                .on_click(move |_, _, cx| {
                                    e_copy.update(cx, |this, cx| {
                                        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
                                            this.url.clone(),
                                        ));
                                        this.status_message = Some(
                                            if is_zh {
                                                "已复制链接"
                                            } else {
                                                "Copied URL"
                                            }
                                            .into(),
                                        );
                                        cx.notify();
                                    });
                                }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "放大 (+)"
                                } else {
                                    "Zoom In (+)"
                                })
                                .on_click(move |_, _, cx| {
                                    e_zin.update(cx, |this, cx| {
                                        let next = (this.zoom_pct + 10).clamp(50, 200);
                                        this.zoom_pct = next;
                                        this.send_command(BrowserCommand::SetZoom {
                                            factor_pct: next,
                                        });
                                        cx.notify();
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "缩小 (−)"
                                } else {
                                    "Zoom Out (−)"
                                })
                                .on_click(move |_, _, cx| {
                                    e_zout.update(cx, |this, cx| {
                                        let next = this.zoom_pct.saturating_sub(10).clamp(50, 200);
                                        this.zoom_pct = next;
                                        this.send_command(BrowserCommand::SetZoom {
                                            factor_pct: next,
                                        });
                                        cx.notify();
                                    });
                                }),
                            )
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    format!("实际大小 ({zoom_pct}%)")
                                } else {
                                    format!("Actual Size ({zoom_pct}%)")
                                })
                                .on_click(move |_, _, cx| {
                                    e_zrst.update(cx, |this, cx| {
                                        this.zoom_pct = 100;
                                        this.send_command(BrowserCommand::SetZoom {
                                            factor_pct: 100,
                                        });
                                        cx.notify();
                                    });
                                }),
                            )
                            .separator()
                            .item(
                                PopupMenuItem::new(if is_zh {
                                    "开发者工具 (DevTools)"
                                } else {
                                    "Open DevTools"
                                })
                                .on_click(move |_, _, cx| {
                                    e_dev.update(cx, |this, _| {
                                        this.send_command(BrowserCommand::OpenDevTools);
                                    });
                                }),
                            )
                    }),
            );

        let viewport_body: AnyElement = if self.overlay_occluded {
            if let Some(host) = self.surface.borrow_mut().as_mut() {
                host.set_visible(false);
            }
            let card_title = if self.title.trim().is_empty() {
                self.url.clone()
            } else {
                self.title.clone()
            };
            let card_url = self.url.clone();
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .child(
                    v_flex()
                        .max_w(px(340.))
                        .p_4()
                        .gap_1p5()
                        .rounded_xl()
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.secondary.opacity(0.45))
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::empty()
                                        .path("icons/globe.svg")
                                        .size(px(14.))
                                        .text_color(theme.muted_foreground),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(card_title),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .truncate()
                                .child(card_url),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if is_zh {
                                    "浮层打开期间已隐藏；页面内容、滚动位置和草稿都会保留。"
                                } else {
                                    "Hidden while an overlay is open; page content, scroll position, and drafts are preserved."
                                }),
                        ),
                )
                .into_any_element()
        } else {
            let surface_cell = Rc::clone(&self.surface);
            let bounds_cell = Rc::clone(&self.last_bounds);
            let initial_url = self.url.clone();
            let host_id = self.host_id;
            let guard = self.route_guard.clone();
            let events_tx = self.events_tx.clone();
            let use_test = self.use_test_surface;
            let parent_window = BrowserParentWindow::from_window(window).ok();
            let scale = window.scale_factor();

            canvas(
                move |bounds, _window, _cx| {
                    *bounds_cell.borrow_mut() = Some(bounds);
                    bounds
                },
                move |bounds, _prepaint, _window, _cx| {
                    if bounds.size.width <= px(1.0) || bounds.size.height <= px(1.0) {
                        if let Some(host) = surface_cell.borrow_mut().as_mut() {
                            host.set_visible(false);
                        }
                        return;
                    }
                    let mut slot = surface_cell.borrow_mut();
                    if slot.is_none() {
                        if use_test {
                            #[cfg(any(test, feature = "test-support"))]
                            {
                                *slot = Some(BrowserSurfaceHost::test(events_tx.clone()));
                            }
                        } else if let Some(parent) = parent_window {
                            let site = BrowserSiteData::for_host(host_id);
                            match BrowserSurfaceHost::start(
                                parent,
                                bounds,
                                scale,
                                &initial_url,
                                site,
                                guard.clone(),
                                events_tx.clone(),
                            ) {
                                Ok(mut host) => {
                                    host.set_visible(true);
                                    *slot = Some(host);
                                }
                                Err(err) => {
                                    let _ = events_tx.try_send(BrowserEvent::Failed {
                                        message: err.to_string(),
                                    });
                                }
                            }
                        }
                    }
                    if let Some(host) = slot.as_mut() {
                        host.set_bounds(bounds, scale);
                        host.set_visible(true);
                    }
                },
            )
            .size_full()
            .into_any_element()
        };

        let mut root = div()
            .id(ElementId::Name(SharedString::from("native-browser-view")))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(toolbar);

        if self.find_open {
            let counter = self
                .find_result
                .map(|(a, t)| format!("{a}/{t}"))
                .unwrap_or_default();
            let mc = self.find_match_case;
            root = root.child(
                h_flex()
                    .id("browser-find-bar")
                    .flex_none()
                    .px_2()
                    .py_1()
                    .gap_1p5()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .text_xs()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.find_input).xsmall()),
                    )
                    .when(!counter.is_empty(), |d| {
                        d.child(div().text_color(theme.muted_foreground).child(counter))
                    })
                    .child(
                        div()
                            .id("browser-find-case")
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .cursor_pointer()
                            .when(mc, |d| d.bg(theme.muted))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.find_match_case = !this.find_match_case;
                                    let q = this.find_input.read(cx).value().to_string();
                                    if !q.is_empty() {
                                        let m = this.find_match_case;
                                        this.send_command(BrowserCommand::Find {
                                            query: q,
                                            forward: true,
                                            match_case: m,
                                        });
                                    }
                                    cx.notify();
                                }),
                            )
                            .child("Aa"),
                    )
                    .child(
                        div()
                            .id("browser-find-prev")
                            .px_1()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let q = this.find_input.read(cx).value().to_string();
                                    if !q.is_empty() {
                                        let m = this.find_match_case;
                                        this.send_command(BrowserCommand::Find {
                                            query: q,
                                            forward: false,
                                            match_case: m,
                                        });
                                    }
                                }),
                            )
                            .child("↑"),
                    )
                    .child(
                        div()
                            .id("browser-find-next")
                            .px_1()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    let q = this.find_input.read(cx).value().to_string();
                                    if !q.is_empty() {
                                        let m = this.find_match_case;
                                        this.send_command(BrowserCommand::Find {
                                            query: q,
                                            forward: true,
                                            match_case: m,
                                        });
                                    }
                                }),
                            )
                            .child("↓"),
                    )
                    .child(
                        div()
                            .id("browser-find-close")
                            .px_1()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.find_open = false;
                                    this.find_result = None;
                                    this.send_command(BrowserCommand::StopFind);
                                    cx.notify();
                                }),
                            )
                            .child("×"),
                    ),
            );
        }

        if self.show_diagnostics {
            let mut diag_box = v_flex()
                .id("browser-diagnostics-drawer")
                .flex_none()
                .max_h(px(140.))
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .border_b_1()
                .border_color(theme.border)
                .bg(theme.secondary.opacity(0.6))
                .text_xs();
            if self.diagnostics.is_empty() {
                diag_box = diag_box.child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child("No console errors or network failures recorded."),
                );
            } else {
                for d in &self.diagnostics {
                    diag_box = diag_box.child(
                        div()
                            .flex_none()
                            .text_color(theme.warning)
                            .child(format!("[{:?}] {}", d.kind, d.message)),
                    );
                }
            }
            root = root.child(diag_box);
        }

        if let Some(status) = &self.status_message {
            root = root.child(
                div()
                    .px_2()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .border_b_1()
                    .border_color(theme.border)
                    .child(status.clone()),
            );
        }

        if self.show_share_composer {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.secondary)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.feedback_input)),
                    )
                    .child(
                        div()
                            .id("browser-share-send")
                            .px_2()
                            .py_0p5()
                            .rounded_sm()
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .text_xs()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.share_captured_feedback(window, cx);
                                }),
                            )
                            .child("Send to Terminal"),
                    ),
            );
        }

        root.child(div().flex_1().min_h_0().size_full().child(viewport_body))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use std::sync::Mutex;

    #[gpui_kit::test]
    fn browser_view_enforces_policy_and_captures_feedback_to_terminal(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let shared = Arc::new(Mutex::new(Vec::<String>::new()));
        let shared_ref = shared.clone();

        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut v = BrowserView::new(
                HostId::LOCAL,
                "https://example.com".into(),
                Some("Example".into()),
                RouteGuard::Open,
                window,
                cx,
            );
            v.set_share_handler(Arc::new(move |payload, _| {
                shared_ref.lock().unwrap().push(payload);
            }));
            v
        });
        cx.run_until_parked();

        // Denied scheme stays blocked and does not replace the current URL.
        view.update_in(cx, |this, window, cx| {
            this.navigate_typed("file:///etc/passwd", window, cx);
            assert_eq!(this.current_url(), "https://example.com");
            assert!(
                this.status_message
                    .as_deref()
                    .is_some_and(|s| s.contains("Blocked"))
            );
        });

        // Allowed URL updates cleanly and issues Navigate command to surface.
        view.update_in(cx, |this, window, cx| {
            this.navigate_typed("localhost:3000", window, cx);
            assert_eq!(this.current_url(), "http://localhost:3000");
        });

        // Capture screenshot and share feedback back to terminal callback.
        view.update_in(cx, |this, _window, cx| {
            this.request_capture(cx);
        });
        cx.run_until_parked();
        view.update_in(cx, |this, window, cx| {
            this.share_captured_feedback(window, cx);
        });
        cx.run_until_parked();

        let delivered = shared.lock().unwrap();
        assert_eq!(delivered.len(), 1);
        assert!(
            delivered[0].contains(".png") || delivered[0].contains("localhost:3000"),
            "share payload should carry captured image path or URL: {:?}",
            delivered[0]
        );
    }
}
