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

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Bounds, Context, ElementId, Entity, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Render, SharedString, Styled as _, Subscription,
    Window, canvas, div, px,
};
use lyrel_foundation::host::HostId;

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
    url: String,
    title: String,
    can_back: bool,
    can_forward: bool,
    zoom_pct: u16,
    route_guard: RouteGuard,
    address_input: Entity<InputState>,
    feedback_input: Entity<InputState>,
    _address_sub: Subscription,
    surface: Rc<RefCell<Option<BrowserSurfaceHost>>>,
    events_tx: smol::channel::Sender<BrowserEvent>,
    events_rx: Option<smol::channel::Receiver<BrowserEvent>>,
    last_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    status_message: Option<String>,
    diagnostics: Vec<PageDiagnosticEvent>,
    last_picked: Option<PickedElement>,
    pending_capture_png: Option<Vec<u8>>,
    show_share_composer: bool,
    element_picker_active: bool,
    use_test_surface: bool,
    _html_mount: Option<HtmlPreviewMount>,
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
        let address_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("Enter URL or search...");
            input.set_value(initial_url.clone(), window, cx);
            input
        });
        let feedback_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional annotation to send with screenshot to terminal/agent...")
        });
        let address_sub =
            cx.subscribe_in(&address_input, window, |this, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let raw = input.read(cx).value().to_string();
                    this.navigate_typed(&raw, window, cx);
                }
            });
        let (events_tx, events_rx) = smol::channel::unbounded();
        let initial_title = title.unwrap_or_else(|| initial_url.clone());

        Self {
            host_id,
            url: initial_url,
            title: initial_title,
            can_back: false,
            can_forward: false,
            zoom_pct: 100,
            route_guard,
            address_input,
            feedback_input,
            _address_sub: address_sub,
            surface: Rc::new(RefCell::new(None)),
            events_tx,
            events_rx: Some(events_rx),
            last_bounds: Rc::new(RefCell::new(None)),
            status_message: None,
            diagnostics: Vec::new(),
            last_picked: None,
            pending_capture_png: None,
            show_share_composer: false,
            element_picker_active: false,
            use_test_surface: cfg!(test),
            _html_mount: None,
            on_share: None,
        }
    }

    pub(crate) fn set_share_handler(&mut self, handler: ShareFeedbackHandler) {
        self.on_share = Some(handler);
    }

    pub(crate) fn set_html_mount(&mut self, mount: HtmlPreviewMount) {
        self._html_mount = Some(mount);
    }

    pub(crate) fn current_url(&self) -> &str {
        &self.url
    }

    pub(crate) fn title(&self) -> &str {
        &self.title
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
        self.url = completed.clone();
        self.status_message = None;
        self.address_input.update(cx, |input, cx| {
            input.set_value(completed.clone(), window, cx);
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
                self.url = url.clone();
                self.can_back = can_back;
                self.can_forward = can_forward;
                self.address_input.update(cx, |input, cx| {
                    input.set_value(url, window, cx);
                });
            }
            BrowserEvent::TitleChanged { title } => {
                if !title.trim().is_empty() {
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
            BrowserEvent::FindResult { .. } => {}
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn test_surface_commands(&self) -> Vec<BrowserCommand> {
        self.surface
            .borrow()
            .as_ref()
            .map(BrowserSurfaceHost::test_commands)
            .unwrap_or_default()
    }
}

fn create_capture_dir(dir: &std::path::Path) -> std::io::Result<()> {
    // Capture staging always targets `std::env::temp_dir()` on the client host.
    let host = lyrel_host::local::shared();
    host.create_dir(dir, true)
}

fn write_capture_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let host = lyrel_host::local::shared();
    host.write_file(path, bytes).map(|_| ())
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_event_loop(window, cx);
        let theme = cx.theme();
        let open_ext_url = self.url.clone();

        let toolbar = div()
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
                    .id("browser-back")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(if self.can_back {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.send_command(BrowserCommand::Back);
                            cx.notify();
                        }),
                    )
                    .child("←"),
            )
            .child(
                div()
                    .id("browser-forward")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(if self.can_forward {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.send_command(BrowserCommand::Forward);
                            cx.notify();
                        }),
                    )
                    .child("→"),
            )
            .child(
                div()
                    .id("browser-reload")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.send_command(BrowserCommand::Reload);
                            cx.notify();
                        }),
                    )
                    .child("↻"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.address_input)),
            )
            .child(
                div()
                    .id("browser-capture")
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(theme.background)
                    .border_1()
                    .border_color(theme.border)
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.request_capture(cx);
                        }),
                    )
                    .child("Capture"),
            )
            .child(
                div()
                    .id("browser-devtools")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.send_command(BrowserCommand::OpenDevTools);
                            cx.notify();
                        }),
                    )
                    .child("DevTools"),
            )
            .child(
                div()
                    .id("browser-open-ext")
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .text_xs()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                        cx.open_url(&open_ext_url);
                    })
                    .child("External"),
            );

        let surface_cell = Rc::clone(&self.surface);
        let bounds_cell = Rc::clone(&self.last_bounds);
        let initial_url = self.url.clone();
        let host_id = self.host_id;
        let guard = self.route_guard.clone();
        let events_tx = self.events_tx.clone();
        let use_test = self.use_test_surface;
        let parent_window = BrowserParentWindow::from_window(window).ok();
        let scale = window.scale_factor();

        let native_viewport = canvas(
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
        .size_full();

        let mut root = div()
            .id(ElementId::Name(SharedString::from("native-browser-view")))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(toolbar);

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

        root.child(div().flex_1().min_h_0().size_full().child(native_viewport))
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
