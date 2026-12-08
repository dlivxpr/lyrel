//! The Windows browsing surface: one WebView2 child window inside the GPUI
//! window, created directly through `webview2-com` (wry is deliberately not
//! used here — the same policy reasons as the diagram surface, and this host
//! needs WebView2's `IsUserInitiated` to answer new-window requests). The
//! durable profile lives in the panel-supplied per-Host partition directory;
//! nothing is in-private, so a development origin keeps its site data between
//! launches. Every route the policy denies is cancelled before it leaves the
//! process, and every answer the page gets is the one this file writes.

use super::super::route::BrowserSiteData;
use super::{
    BrowserCommand, BrowserEvent, BrowserParentWindow, BrowserSurfaceError, DiagnosticKind,
    ElementRect, PageDiagnosticEvent, PickedElement, RouteGuard,
};
use gpui_kit::{Bounds, Pixels};
use smol::channel::Sender;
use std::cell::RefCell;
use std::rc::Rc;
use std::result::Result;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::*;
use windows::Win32::Foundation::{HGLOBAL, HWND, RECT};
use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, IStream, STREAM_SEEK_END, STREAM_SEEK_SET,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER,
    SetWindowPos, ShowWindow, WINDOW_EX_STYLE, WS_CHILD, WS_CLIPCHILDREN, WS_CLIPSIBLINGS,
    WS_VISIBLE,
};
use windows::core::{HSTRING, Interface, PCWSTR, PWSTR};

struct Shared {
    host: HWND,
    env: Option<ICoreWebView2Environment>,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    initial_url: String,
    visible: bool,
    pending_captures: usize,
    /// Whether the WebView currently holds keyboard focus, tracked from the
    /// controller's GotFocus/LostFocus pair so a cover can hand it back.
    focused: bool,
    rect: RECT,
    closed: bool,
    /// The loopback rule the panel set for this page (#392).
    guard: RouteGuard,
    find_query: String,
    find_case: bool,
    picker_active: bool,
    cdp_receivers: Vec<ICoreWebView2DevToolsProtocolEventReceiver>,
    sender: Sender<BrowserEvent>,
}

pub struct Host {
    shared: Rc<RefCell<Shared>>,
    host: HWND,
}

impl Host {
    pub fn start(
        parent: BrowserParentWindow,
        bounds: Bounds<Pixels>,
        scale: f32,
        url: &str,
        site: BrowserSiteData,
        guard: RouteGuard,
        events: Sender<BrowserEvent>,
    ) -> Result<Self, BrowserSurfaceError> {
        let rect = physical_rect(bounds, scale)?;
        if rect.right <= rect.left || rect.bottom <= rect.top {
            return Err(BrowserSurfaceError::InvalidBounds);
        }
        let host = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                windows::core::w!("STATIC"),
                windows::core::w!(""),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                Some(parent.hwnd),
                None,
                None,
                None,
            )
        }
        .map_err(|error| BrowserSurfaceError::Platform(error.to_string()))?;

        let shared = Rc::new(RefCell::new(Shared {
            host,
            env: None,
            controller: None,
            webview: None,
            initial_url: url.to_string(),
            visible: true,
            pending_captures: 0,
            focused: false,
            rect,
            closed: false,
            guard,
            find_query: String::new(),
            find_case: false,
            picker_active: false,
            cdp_receivers: Vec::new(),
            sender: events,
        }));
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        Self::create_environment(&shared, &site.dir);
        Ok(Self { shared, host })
    }

    fn create_environment(shared: &Rc<RefCell<Shared>>, data_dir: &std::path::Path) {
        if shared.borrow().closed {
            return;
        }
        let options = CoreWebView2EnvironmentOptions::default();
        unsafe {
            options.set_additional_browser_arguments(
                "--disable-background-networking --disable-component-update \
                 --disable-domain-reliability --disable-sync --no-first-run \
                 --no-default-browser-check --metrics-recording-only \
                 --disable-features=OptimizationHints,MediaRouter,Translate"
                    .to_string(),
            );
            options.set_are_browser_extensions_enabled(false);
        }
        let environment_options = ICoreWebView2EnvironmentOptions::from(options);
        let handler_shared = shared.clone();
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |result, env| {
                if let Err(error) = result {
                    fail(&handler_shared, error.to_string());
                    return Ok(());
                }
                let Some(env) = env else {
                    fail(&handler_shared, "WebView2 returned no environment");
                    return Ok(());
                };
                {
                    let mut state = handler_shared.borrow_mut();
                    if state.closed {
                        return Ok(());
                    }
                    state.env = Some(env.clone());
                }
                Self::create_controller(&handler_shared, env);
                Ok(())
            }));
        let data_dir = HSTRING::from(data_dir.to_string_lossy().as_ref());
        let created = unsafe {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &data_dir,
                &environment_options,
                &handler,
            )
        };
        if let Err(error) = created {
            fail(shared, error.to_string());
        }
    }

    fn create_controller(shared: &Rc<RefCell<Shared>>, env: ICoreWebView2Environment) {
        let host = match shared.try_borrow() {
            Ok(state) if !state.closed => state.host,
            _ => return,
        };
        let handler_shared = shared.clone();
        let handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
            move |result, controller| {
                if let Err(error) = result {
                    fail(&handler_shared, error.to_string());
                    return Ok(());
                }
                let Some(controller) = controller else {
                    fail(&handler_shared, "WebView2 returned no controller");
                    return Ok(());
                };
                Self::finish_controller(&handler_shared, controller);
                Ok(())
            },
        ));
        let created = unsafe { env.CreateCoreWebView2Controller(host, &handler) };
        if let Err(error) = created {
            fail(shared, error.to_string());
        }
    }

    fn finish_controller(shared: &Rc<RefCell<Shared>>, controller: ICoreWebView2Controller) {
        let result = unsafe { Self::configure(shared, &controller) };
        if let Err(error) = result {
            fail(shared, error.to_string());
            return;
        }
        let (bounds, visible, initial_url) = {
            let mut state = shared.borrow_mut();
            if state.closed {
                let _ = unsafe { controller.Close() };
                return;
            }
            state.controller = Some(controller.clone());
            (state.rect, state.visible, state.initial_url.clone())
        };
        unsafe {
            // The controller's bounds are relative to its host HWND, which
            // already sits at `bounds` inside the GPUI window; using the
            // window-relative rect here would offset the WebView twice.
            let _ = controller.SetBounds(RECT {
                left: 0,
                top: 0,
                right: bounds.right - bounds.left,
                bottom: bounds.bottom - bounds.top,
            });
            let _ = controller.SetIsVisible(visible);
        }
        let Some(webview) = shared.borrow().webview.clone() else {
            fail(shared, "WebView2 returned no document");
            return;
        };
        if let Err(error) = unsafe { webview.Navigate(&HSTRING::from(initial_url.as_str())) } {
            fail(shared, error.to_string());
        }
    }

    unsafe fn configure(
        shared: &Rc<RefCell<Shared>>,
        controller: &ICoreWebView2Controller,
    ) -> windows::core::Result<()> {
        let webview = unsafe { controller.CoreWebView2()? };
        {
            let mut state = shared.borrow_mut();
            if state.closed {
                return Ok(());
            }
            state.webview = Some(webview.clone());
        }
        let settings = unsafe { webview.Settings()? };
        unsafe {
            // DevTools and zoom are enabled for frontend debugging; script
            // dialogs, host objects, status bar, and page->workbench web
            // messages remain disabled.
            settings.SetAreDevToolsEnabled(true)?;
            settings.SetAreDefaultScriptDialogsEnabled(false)?;
            settings.SetAreHostObjectsAllowed(false)?;
            settings.SetIsStatusBarEnabled(false)?;
            settings.SetIsZoomControlEnabled(true)?;
            settings.SetIsScriptEnabled(true)?;
            settings.SetIsWebMessageEnabled(false)?;
        }
        if let Ok(settings4) = settings.cast::<ICoreWebView2Settings4>() {
            let _ = unsafe { settings4.SetIsGeneralAutofillEnabled(false) };
            let _ = unsafe { settings4.SetIsPasswordAutosaveEnabled(false) };
        }
        if let Ok(settings5) = settings.cast::<ICoreWebView2Settings5>() {
            let _ = unsafe { settings5.SetIsPinchZoomEnabled(false) };
        }
        if let Ok(controller4) = controller.cast::<ICoreWebView2Controller4>() {
            unsafe { controller4.SetAllowExternalDrop(false)? };
        }

        let mut token = 0i64;

        // The controller's focus pair is the authoritative answer to "was the
        // page holding the keyboard?" when a workbench cover goes up.
        let focused_shared = shared.clone();
        unsafe {
            controller.add_GotFocus(
                &FocusChangedEventHandler::create(Box::new(move |_, _| {
                    focused_shared.borrow_mut().focused = true;
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let blurred_shared = shared.clone();
        unsafe {
            controller.add_LostFocus(
                &FocusChangedEventHandler::create(Box::new(move |_, _| {
                    blurred_shared.borrow_mut().focused = false;
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let zoom_shared = shared.clone();
        unsafe {
            let _ = controller.add_ZoomFactorChanged(
                &ZoomFactorChangedEventHandler::create(Box::new(move |controller, _| {
                    let Some(controller) = controller else {
                        return Ok(());
                    };
                    let mut factor = 1.0f64;
                    if controller.ZoomFactor(&mut factor).is_ok() {
                        let factor_pct = (factor * 100.0).round().clamp(50.0, 200.0) as u16;
                        emit(&zoom_shared, BrowserEvent::ZoomChanged { factor_pct });
                    }
                    Ok(())
                })),
                &mut token,
            );
        }
        let accel_shared = shared.clone();
        unsafe {
            let _ = controller.add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut vk = 0u32;
                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                    if args.VirtualKey(&mut vk).is_err() || args.KeyEventKind(&mut kind).is_err() {
                        return Ok(());
                    }
                    // VK_ESCAPE (0x1B) cancels element picker while WebView2 holds Win32 focus.
                    if vk == 0x1B && kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN {
                        let webview = {
                            let mut state = accel_shared.borrow_mut();
                            if !state.picker_active {
                                None
                            } else {
                                state.picker_active = false;
                                state.webview.clone()
                            }
                        };
                        if let Some(webview) = webview {
                            set_element_picker(&accel_shared, &webview, false);
                            let _ = args.SetHandled(true);
                            emit(&accel_shared, BrowserEvent::ElementPickerCancelled);
                        }
                    }
                    Ok(())
                })),
                &mut token,
            );
        }

        // Top-level routes: HTTP, HTTPS, about:blank. Everything else —
        // file:, ftp:, data:, custom schemes — is cancelled before it leaves
        // the process.
        let nav_shared = shared.clone();
        unsafe {
            webview.add_NavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let uri = match argument_uri(&args) {
                        Ok(uri) => uri,
                        Err(_) => return Ok(()),
                    };
                    if super::super::policy::classify(&uri) == super::super::policy::Route::Deny {
                        let _ = args.SetCancel(true);
                        emit(
                            &nav_shared,
                            BrowserEvent::Blocked {
                                reason: format!("navigation to {uri}"),
                            },
                        );
                        return Ok(());
                    }
                    // The verified-forward guard (#392): a Host-bound page
                    // may only load the loopback origin the panel verified.
                    // A reload, a history entry, a redirect or a page's own
                    // loopback link is cancelled here before it can reach a
                    // coincident desktop service.
                    let allowed = match nav_shared.try_borrow() {
                        Ok(state) => state.guard.allows(&uri),
                        Err(_) => false,
                    };
                    if !allowed {
                        let _ = args.SetCancel(true);
                        emit(&nav_shared, BrowserEvent::RouteBlocked { url: uri });
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // A subframe must obey the same navigation guard, without replacing
        // the top-level page when the frame's route is refused.
        let frame_shared = shared.clone();
        unsafe {
            webview.add_FrameNavigationStarting(
                &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let uri = match argument_uri(&args) {
                        Ok(uri) => uri,
                        Err(_) => {
                            let _ = args.SetCancel(true);
                            return Ok(());
                        }
                    };
                    let allowed = frame_shared
                        .try_borrow()
                        .is_ok_and(|state| state.guard.allows(&uri));
                    if !allowed
                        || super::super::policy::classify(&uri) == super::super::policy::Route::Deny
                    {
                        let _ = args.SetCancel(true);
                        emit(
                            &frame_shared,
                            BrowserEvent::Blocked {
                                reason: format!("frame navigation to {uri}"),
                            },
                        );
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // New windows. Only a user-initiated request becomes a sibling tab;
        // a script-opened popup is cancelled here and never surfaces.
        let new_window_shared = shared.clone();
        unsafe {
            webview.add_NewWindowRequested(
                &NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let _ = args.SetHandled(true);
                    let uri = match new_window_uri(&args) {
                        Ok(uri) => uri,
                        Err(_) => return Ok(()),
                    };
                    if super::super::policy::classify(&uri) != super::super::policy::Route::Load {
                        emit(
                            &new_window_shared,
                            BrowserEvent::Blocked {
                                reason: format!("a new window to {uri}"),
                            },
                        );
                        return Ok(());
                    }
                    let allowed = match new_window_shared.try_borrow() {
                        Ok(state) => state.guard.allows(&uri),
                        Err(_) => false,
                    };
                    if !allowed {
                        emit(&new_window_shared, BrowserEvent::RouteBlocked { url: uri });
                        return Ok(());
                    }
                    let mut flag = windows::core::BOOL(0);
                    let user_initiated = args.IsUserInitiated(&mut flag).is_ok() && flag.as_bool();
                    if user_initiated {
                        emit(&new_window_shared, BrowserEvent::NewWindow { url: uri });
                    } else {
                        emit(
                            &new_window_shared,
                            BrowserEvent::Blocked {
                                reason: "an unsolicited popup".to_string(),
                            },
                        );
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // No downloads. The preview is not a downloader; a site that asks is
        // refused, and the page stays where it was.
        let download_shared = shared.clone();
        let webview4: ICoreWebView2_4 = webview.cast()?;
        unsafe {
            webview4.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let _ = args.SetCancel(true);
                    emit(
                        &download_shared,
                        BrowserEvent::Blocked {
                            reason: "a download".to_string(),
                        },
                    );
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // Device permissions (camera, microphone, geolocation, …) default to
        // deny. There is no grant path in the preview; a site that needs one
        // belongs in the system browser.
        let permission_shared = shared.clone();
        unsafe {
            webview.add_PermissionRequested(
                &PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let _ = args.SetState(COREWEBVIEW2_PERMISSION_STATE_DENY);
                    emit(
                        &permission_shared,
                        BrowserEvent::Blocked {
                            reason: "a browser permission".to_string(),
                        },
                    );
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // The page asking to close its window is not a request the preview
        // honours: the tab's close control is the strip's.
        let close_shared = shared.clone();
        unsafe {
            webview.add_WindowCloseRequested(
                &WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
                    emit(
                        &close_shared,
                        BrowserEvent::Blocked {
                            reason: "the page asked to close its window".to_string(),
                        },
                    );
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // Same-document changes have no ContentLoading event.
        let source_shared = shared.clone();
        unsafe {
            webview.add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |webview, args| {
                    let (Some(webview), Some(args)) = (webview, args) else {
                        return Ok(());
                    };
                    let mut new_document = windows::core::BOOL(0);
                    args.IsNewDocument(&mut new_document)?;
                    if !new_document.as_bool() {
                        emit_navigated(&source_shared, &webview);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // A new source alone can be a browser error page. Wait for a real
        // document so a failed navigation doesn't release the HTML mount.
        let content_shared = shared.clone();
        unsafe {
            webview.add_ContentLoading(
                &ContentLoadingEventHandler::create(Box::new(move |webview, args| {
                    let (Some(webview), Some(args)) = (webview, args) else {
                        return Ok(());
                    };
                    let mut error_page = windows::core::BOOL(0);
                    args.IsErrorPage(&mut error_page)?;
                    if !error_page.as_bool() {
                        emit_navigated(&content_shared, &webview);
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        let title_shared = shared.clone();
        unsafe {
            webview.add_DocumentTitleChanged(
                &DocumentTitleChangedEventHandler::create(Box::new(move |webview, _| {
                    let Some(webview) = webview else {
                        return Ok(());
                    };
                    let mut title = PWSTR::null();
                    if webview.DocumentTitle(&mut title).is_err() {
                        return Ok(());
                    }
                    emit(
                        &title_shared,
                        BrowserEvent::TitleChanged {
                            title: take_pwstr(title),
                        },
                    );
                    Ok(())
                })),
                &mut token,
            )?;
        }

        // Load failures surface where the chrome can say so.
        let load_shared = shared.clone();
        unsafe {
            webview.add_NavigationCompleted(
                &NavigationCompletedEventHandler::create(Box::new(move |webview, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let mut success = windows::core::BOOL(0);
                    let _ = args.IsSuccess(&mut success);
                    if success.as_bool() {
                        // History may have changed after ContentLoading.
                        if let Some(webview) = webview.as_ref() {
                            emit_navigated(&load_shared, webview);
                        }
                        emit(&load_shared, BrowserEvent::Ready);
                        return Ok(());
                    }
                    let mut status = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
                    let _ = args.WebErrorStatus(&mut status);
                    let url = webview
                        .and_then(|webview| {
                            let mut source = PWSTR::null();
                            webview.Source(&mut source).ok()?;
                            Some(take_pwstr(source))
                        })
                        .unwrap_or_default();
                    emit(
                        &load_shared,
                        BrowserEvent::LoadFailed {
                            url,
                            message: format!("navigation failed ({status:?})"),
                        },
                    );
                    Ok(())
                })),
                &mut token,
            )?;
        }

        if let Ok(webview28) = webview.cast::<ICoreWebView2_28>()
            && let Ok(find) = unsafe { webview28.Find() }
        {
            let active_shared = shared.clone();
            let _ = unsafe {
                find.add_ActiveMatchIndexChanged(
                    &FindActiveMatchIndexChangedEventHandler::create(Box::new(move |find, _| {
                        if let Some(find) = find {
                            emit_find_result(&active_shared, &find);
                        }
                        Ok(())
                    })),
                    &mut token,
                )
            };
            let count_shared = shared.clone();
            let _ = unsafe {
                find.add_MatchCountChanged(
                    &FindMatchCountChangedEventHandler::create(Box::new(move |find, _| {
                        if let Some(find) = find {
                            emit_find_result(&count_shared, &find);
                        }
                        Ok(())
                    })),
                    &mut token,
                )
            };
        }

        install_cdp_observers(shared, &webview);
        Ok(())
    }

    pub fn set_bounds(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        let Ok(rect) = physical_rect(bounds, scale) else {
            return;
        };
        let (host, controller) = {
            let mut state = self.shared.borrow_mut();
            if state.closed {
                return;
            }
            state.rect = rect;
            (state.host, state.controller.clone())
        };
        unsafe {
            let _ = SetWindowPos(
                host,
                None,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            if let Some(controller) = controller {
                let _ = controller.SetBounds(RECT {
                    left: 0,
                    top: 0,
                    right: rect.right - rect.left,
                    bottom: rect.bottom - rect.top,
                });
            }
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        let (host, update_controller) = {
            let mut state = self.shared.borrow_mut();
            if state.closed || state.visible == visible {
                return;
            }
            state.visible = visible;
            (
                state.host,
                (visible || state.pending_captures == 0)
                    .then(|| state.controller.clone())
                    .flatten(),
            )
        };
        unsafe {
            let _ = ShowWindow(host, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            // Hiding the child gives the overlay input and paint precedence.
            // Turning off WebView2 first would stall CapturePreview's callback.
            if let Some(controller) = update_controller {
                let _ = controller.SetIsVisible(visible);
            }
        }
    }

    #[allow(dead_code)]
    pub fn focus(&mut self) {
        let controller = self.shared.borrow().controller.clone();
        if let Some(controller) = controller {
            unsafe {
                let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
            }
        }
    }

    /// Whether the controller reports page focus.
    #[allow(dead_code)]
    pub fn has_focus(&self) -> bool {
        self.shared.borrow().focused
    }

    pub fn command(&mut self, command: BrowserCommand) -> Result<(), BrowserSurfaceError> {
        let webview = self.shared.borrow().webview.clone();
        let Some(webview) = webview else {
            return Err(BrowserSurfaceError::Platform(
                "the browser surface is not ready".into(),
            ));
        };
        if self.shared.borrow().closed {
            return Err(BrowserSurfaceError::Platform(
                "the browser surface is closed".into(),
            ));
        }
        unsafe {
            match command {
                BrowserCommand::Back => {
                    let _ = webview.GoBack();
                }
                BrowserCommand::Forward => {
                    let _ = webview.GoForward();
                }
                BrowserCommand::Reload => {
                    let _ = webview.Reload();
                }
                BrowserCommand::OpenDevTools => {
                    let _ = webview.OpenDevToolsWindow();
                }
                BrowserCommand::SetZoom { factor_pct } => {
                    if let Some(controller) = self.shared.borrow().controller.clone() {
                        let factor = f64::from(factor_pct.clamp(50, 200)) / 100.0;
                        let _ = controller.SetZoomFactor(factor);
                    }
                }
                BrowserCommand::Find {
                    query,
                    forward,
                    match_case,
                } => {
                    self.run_find(&webview, query, forward, match_case);
                }
                BrowserCommand::StopFind => {
                    self.stop_find(&webview);
                }
                BrowserCommand::SetElementPicker { active } => {
                    self.shared.borrow_mut().picker_active = active;
                    set_element_picker(&self.shared, &webview, active);
                }
                BrowserCommand::Navigate { url } => {
                    webview
                        .Navigate(&HSTRING::from(url.as_str()))
                        .map_err(|error| BrowserSurfaceError::Platform(error.to_string()))?;
                }
                BrowserCommand::SetRouteGuard { guard } => {
                    self.shared.borrow_mut().guard = guard;
                }
                BrowserCommand::Capture { request } => {
                    // The stream is empty and owns its HGLOBAL; WebView2
                    // writes PNG bytes into it before the handler runs.
                    let stream: IStream =
                        CreateStreamOnHGlobal(HGLOBAL(std::ptr::null_mut()), true)
                            .map_err(|error| BrowserSurfaceError::Platform(error.to_string()))?;
                    let read_back = stream.clone();
                    let shared = self.shared.clone();
                    let handler = CapturePreviewCompletedHandler::create(Box::new(
                        move |result: windows::core::Result<()>| {
                            finish_capture(&shared);
                            let captured = result
                                .map_err(|error| error.to_string())
                                .and_then(|()| stream_png(&read_back));
                            match captured {
                                Ok(png) => emit(&shared, BrowserEvent::Captured { request, png }),
                                Err(message) => emit(
                                    &shared,
                                    BrowserEvent::CaptureFailed {
                                        request,
                                        message: format!(
                                            "the page could not be captured: {message}"
                                        ),
                                    },
                                ),
                            }
                            Ok(())
                        },
                    ));
                    self.shared.borrow_mut().pending_captures += 1;
                    if let Err(error) = webview.CapturePreview(
                        COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                        &stream,
                        &handler,
                    ) {
                        finish_capture(&self.shared);
                        return Err(BrowserSurfaceError::Platform(error.to_string()));
                    }
                }
            }
        }
        Ok(())
    }

    fn run_find(
        &mut self,
        webview: &ICoreWebView2,
        query: String,
        forward: bool,
        match_case: bool,
    ) {
        if query.is_empty() {
            self.stop_find(webview);
            return;
        }
        let Ok(webview28) = webview.cast::<ICoreWebView2_28>() else {
            return;
        };
        let Ok(find) = (unsafe { webview28.Find() }) else {
            return;
        };
        let same_session = {
            let state = self.shared.borrow();
            state.find_query == query && state.find_case == match_case
        };
        if same_session {
            unsafe {
                if forward {
                    let _ = find.FindNext();
                } else {
                    let _ = find.FindPrevious();
                }
            }
            emit_find_result(&self.shared, &find);
            return;
        }
        let env = self.shared.borrow().env.clone();
        let Some(env15) = env.and_then(|env| env.cast::<ICoreWebView2Environment15>().ok()) else {
            return;
        };
        let Ok(options) = (unsafe { env15.CreateFindOptions() }) else {
            return;
        };
        unsafe {
            let _ = options.SetFindTerm(&HSTRING::from(query.as_str()));
            let _ = options.SetIsCaseSensitive(match_case);
            let _ = options.SetShouldHighlightAllMatches(true);
            let _ = options.SetSuppressDefaultFindDialog(true);
        }
        {
            let mut state = self.shared.borrow_mut();
            state.find_query = query;
            state.find_case = match_case;
        }
        let shared = self.shared.clone();
        let find_done = find.clone();
        let handler = FindStartCompletedHandler::create(Box::new(move |_| {
            if !forward {
                unsafe {
                    let _ = find_done.FindPrevious();
                }
            }
            emit_find_result(&shared, &find_done);
            Ok(())
        }));
        unsafe {
            let _ = find.Start(&options, &handler);
        }
    }

    fn stop_find(&mut self, webview: &ICoreWebView2) {
        {
            let mut state = self.shared.borrow_mut();
            state.find_query.clear();
            state.find_case = false;
        }
        if let Ok(webview28) = webview.cast::<ICoreWebView2_28>()
            && let Ok(find) = unsafe { webview28.Find() }
        {
            unsafe {
                let _ = find.Stop();
            }
        }
        emit(
            &self.shared,
            BrowserEvent::FindResult {
                active: 0,
                total: 0,
            },
        );
    }
}

fn emit_navigated(shared: &Rc<RefCell<Shared>>, webview: &ICoreWebView2) {
    let mut source = PWSTR::null();
    let mut back = windows::core::BOOL(0);
    let mut forward = windows::core::BOOL(0);
    let url = unsafe {
        if webview.Source(&mut source).is_err() {
            return;
        }
        let _ = webview.CanGoBack(&mut back);
        let _ = webview.CanGoForward(&mut forward);
        take_pwstr(source)
    };
    emit(
        shared,
        BrowserEvent::Navigated {
            url,
            can_back: back.as_bool(),
            can_forward: forward.as_bool(),
        },
    );
}

fn finish_capture(shared: &RefCell<Shared>) {
    let controller = {
        let mut state = shared.borrow_mut();
        state.pending_captures -= 1;
        if state.visible || state.pending_captures != 0 {
            return;
        }
        state.controller.clone()
    };
    if let Some(controller) = controller {
        let _ = unsafe { controller.SetIsVisible(false) };
    }
}

/// Reads the PNG bytes WebView2 wrote into one in-memory stream, bounded so a
/// pathological page cannot turn a share into an unbounded allocation.
unsafe fn stream_png(stream: &IStream) -> Result<Vec<u8>, String> {
    const MAX_CAPTURE_BYTES: u64 = 64 * 1024 * 1024;
    unsafe {
        let mut end = 0u64;
        stream
            .Seek(0, STREAM_SEEK_END, Some(&mut end))
            .map_err(|error| error.to_string())?;
        if end > MAX_CAPTURE_BYTES {
            return Err(format!("the capture is {end} bytes; the limit is 64 MiB"));
        }
        stream
            .Seek(0, STREAM_SEEK_SET, None)
            .map_err(|error| error.to_string())?;
        let mut bytes = vec![0u8; end as usize];
        let mut read = 0u32;
        if !bytes.is_empty() {
            let hr = stream.Read(bytes.as_mut_ptr().cast(), end as u32, Some(&mut read));
            if hr.is_err() {
                return Err(windows::core::Error::from(hr).to_string());
            }
        }
        bytes.truncate(read as usize);
        Ok(bytes)
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let (controller, sender) = {
            let mut state = self.shared.borrow_mut();
            state.closed = true;
            state.webview = None;
            state.env = None;
            state.cdp_receivers.clear();
            (state.controller.take(), state.sender.clone())
        };
        if let Some(controller) = controller {
            unsafe {
                let _ = controller.Close();
            }
        }
        unsafe {
            let _ = DestroyWindow(self.host);
        }
        // The per-Host partition directory is deliberately kept: it is the
        // durable site data this Host's pages accumulated, restored with the
        // tab on the next launch. Contrast the diagram surface, whose temp
        // profile is deleted with the presentation.
        let _ = sender.try_send(BrowserEvent::Closed);
    }
}

fn physical_rect(bounds: Bounds<Pixels>, scale: f32) -> Result<RECT, BrowserSurfaceError> {
    let x = (f32::from(bounds.origin.x) * scale).round() as i32;
    let y = (f32::from(bounds.origin.y) * scale).round() as i32;
    let width = (f32::from(bounds.size.width) * scale).round() as i32;
    let height = (f32::from(bounds.size.height) * scale).round() as i32;
    if width <= 0 || height <= 0 {
        return Err(BrowserSurfaceError::InvalidBounds);
    }
    Ok(RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    })
}

unsafe fn argument_uri(
    args: &ICoreWebView2NavigationStartingEventArgs,
) -> windows::core::Result<String> {
    let mut uri = PWSTR::null();
    unsafe { args.Uri(&mut uri)? };
    Ok(take_pwstr(uri))
}

unsafe fn new_window_uri(
    args: &ICoreWebView2NewWindowRequestedEventArgs,
) -> windows::core::Result<String> {
    let mut uri = PWSTR::null();
    unsafe { args.Uri(&mut uri)? };
    Ok(take_pwstr(uri))
}

fn take_pwstr(ptr: PWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut end = ptr;
    // SAFETY: WebView2 returns null-terminated string buffers owned by the
    // caller only for the length of this call; measuring then copying stays
    // inside the buffer.
    unsafe {
        while *end.0 != 0 {
            end = PWSTR(end.0.add(1));
        }
        let len = end.0.offset_from(ptr.0) as usize;
        let slice = std::slice::from_raw_parts(ptr.0, len);
        String::from_utf16_lossy(slice)
    }
}

fn emit(shared: &Rc<RefCell<Shared>>, event: BrowserEvent) {
    let sender = match shared.try_borrow() {
        Ok(state) => state.sender.clone(),
        Err(_) => return,
    };
    let _ = sender.try_send(event);
}

fn fail(shared: &Rc<RefCell<Shared>>, message: impl Into<String>) {
    {
        let mut state = shared.borrow_mut();
        if state.closed {
            return;
        }
        state.closed = true;
    }
    emit(
        shared,
        BrowserEvent::Failed {
            message: message.into(),
        },
    );
}

fn emit_find_result(shared: &Rc<RefCell<Shared>>, find: &ICoreWebView2Find) {
    let mut active = 0i32;
    let mut total = 0i32;
    unsafe {
        let _ = find.ActiveMatchIndex(&mut active);
        let _ = find.MatchCount(&mut total);
    }
    emit(
        shared,
        BrowserEvent::FindResult {
            active: active.max(0) as usize,
            total: total.max(0) as usize,
        },
    );
}

fn cdp_call_noop(webview: &ICoreWebView2, method: &str, params: &str) {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
    unsafe {
        let _ = webview.CallDevToolsProtocolMethod(
            &HSTRING::from(method),
            &HSTRING::from(params),
            &handler,
        );
    }
}

fn set_element_picker(shared: &Rc<RefCell<Shared>>, webview: &ICoreWebView2, active: bool) {
    if active {
        cdp_call_noop(webview, "DOM.enable", "{}");
        let shared_cb = shared.clone();
        let webview_cb = webview.clone();
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |_, _| {
            if !shared_cb.borrow().picker_active {
                return Ok(());
            }
            cdp_call_noop(
                &webview_cb,
                "Overlay.setInspectMode",
                r#"{"mode":"searchForNode","highlightConfig":{"showInfo":true,"showStyles":true,"contentColor":{"r":31,"g":107,"b":240,"a":0.20},"borderColor":{"r":31,"g":107,"b":240,"a":0.85}}}"#,
            );
            Ok(())
        }));
        unsafe {
            let _ = webview.CallDevToolsProtocolMethod(
                &HSTRING::from("Overlay.enable"),
                &HSTRING::from("{}"),
                &handler,
            );
        }
    } else {
        cdp_call_noop(webview, "Overlay.hideHighlight", "{}");
        cdp_call_noop(webview, "Overlay.setInspectMode", r#"{"mode":"none"}"#);
        cdp_call_noop(webview, "Overlay.disable", "{}");
    }
}

fn install_cdp_observers(shared: &Rc<RefCell<Shared>>, webview: &ICoreWebView2) {
    cdp_call_noop(webview, "Runtime.enable", "{}");
    cdp_call_noop(webview, "Network.enable", "{}");

    let mut receivers = Vec::new();
    let mut token = 0i64;

    if let Ok(receiver) = unsafe {
        webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Runtime.consoleAPICalled"))
    } {
        let shared_cb = shared.clone();
        let _ = unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(json) = cdp_event_json(args.as_ref())
                        && let Some(diag) = parse_cdp_console(&json)
                    {
                        emit(&shared_cb, BrowserEvent::Diagnostic(diag));
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        receivers.push(receiver);
    }

    if let Ok(receiver) = unsafe {
        webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Runtime.exceptionThrown"))
    } {
        let shared_cb = shared.clone();
        let _ = unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(json) = cdp_event_json(args.as_ref())
                        && let Some(diag) = parse_cdp_exception(&json)
                    {
                        emit(&shared_cb, BrowserEvent::Diagnostic(diag));
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        receivers.push(receiver);
    }

    if let Ok(receiver) = unsafe {
        webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Network.responseReceived"))
    } {
        let shared_cb = shared.clone();
        let _ = unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(json) = cdp_event_json(args.as_ref())
                        && let Some(diag) = parse_cdp_network_response(&json)
                    {
                        emit(&shared_cb, BrowserEvent::Diagnostic(diag));
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        receivers.push(receiver);
    }

    if let Ok(receiver) =
        unsafe { webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Network.loadingFailed")) }
    {
        let shared_cb = shared.clone();
        let _ = unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    if let Some(json) = cdp_event_json(args.as_ref())
                        && let Some(diag) = parse_cdp_network_failed(&json)
                    {
                        emit(&shared_cb, BrowserEvent::Diagnostic(diag));
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        receivers.push(receiver);
    }

    if let Ok(receiver) = unsafe {
        webview.GetDevToolsProtocolEventReceiver(&HSTRING::from("Overlay.inspectNodeRequested"))
    } {
        let shared_cb = shared.clone();
        let _ = unsafe {
            receiver.add_DevToolsProtocolEventReceived(
                &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |_, args| {
                    let Some(json) = cdp_event_json(args.as_ref()) else {
                        return Ok(());
                    };
                    let Ok(value) = serde_json::from_str::<serde_json::Value>(&json) else {
                        return Ok(());
                    };
                    let Some(backend_node_id) = value.get("backendNodeId").and_then(|v| v.as_i64())
                    else {
                        return Ok(());
                    };
                    let webview = {
                        let mut state = shared_cb.borrow_mut();
                        state.picker_active = false;
                        state.webview.clone()
                    };
                    if let Some(webview) = webview {
                        set_element_picker(&shared_cb, &webview, false);
                        resolve_and_emit_picked_element(&shared_cb, &webview, backend_node_id);
                    }
                    Ok(())
                })),
                &mut token,
            )
        };
        receivers.push(receiver);
    }

    shared.borrow_mut().cdp_receivers = receivers;
}

fn cdp_event_json(
    args: Option<&ICoreWebView2DevToolsProtocolEventReceivedEventArgs>,
) -> Option<String> {
    let args = args?;
    let mut ptr = PWSTR::null();
    unsafe { args.ParameterObjectAsJson(&mut ptr).ok()? };
    Some(take_pwstr(ptr))
}

fn resolve_and_emit_picked_element(
    shared: &Rc<RefCell<Shared>>,
    webview: &ICoreWebView2,
    backend_node_id: i64,
) {
    let params = serde_json::json!({ "backendNodeId": backend_node_id }).to_string();
    let shared_resolve = shared.clone();
    let webview_resolve = webview.clone();
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
        move |result, json_str| {
            if result.is_err() {
                emit(&shared_resolve, BrowserEvent::ElementPickerCancelled);
                return Ok(());
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(&json_str) else {
                emit(&shared_resolve, BrowserEvent::ElementPickerCancelled);
                return Ok(());
            };
            let Some(object_id) = value
                .pointer("/object/objectId")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                emit(&shared_resolve, BrowserEvent::ElementPickerCancelled);
                return Ok(());
            };
            let fn_decl = r#"function() {
                if (!(this instanceof Element)) return null;
                const el = this;
                const tag = el.tagName.toLowerCase();
                const buildSelector = (node) => {
                    if (node.id) return '#' + CSS.escape(node.id);
                    const testId = node.getAttribute('data-testid');
                    if (testId) return '[data-testid="' + testId.replace(/"/g, '\\"') + '"]';
                    const parts = [];
                    let cur = node;
                    for (let i = 0; i < 4 && cur && cur.nodeType === 1; i++) {
                        let part = cur.tagName.toLowerCase();
                        if (cur.id) {
                            parts.unshift('#' + CSS.escape(cur.id));
                            break;
                        }
                        const cls = Array.from(cur.classList).slice(0, 2).map(c => '.' + CSS.escape(c)).join('');
                        part += cls;
                        parts.unshift(part);
                        cur = cur.parentElement;
                    }
                    return parts.join(' > ');
                };
                const r = el.getBoundingClientRect();
                const cs = window.getComputedStyle(el);
                const keys = ['display','position','color','background-color','font-size','font-weight','padding','margin'];
                const styles = keys.map(k => [k, cs.getPropertyValue(k)]).filter(([,v]) => v && v !== 'none' && v !== '0px' && v !== 'normal');
                const text = (el.innerText || el.textContent || '').replace(/\s+/g, ' ').trim().slice(0, 120);
                const outer = (el.outerHTML || '').replace(/\s+/g, ' ').trim().slice(0, 500);
                return {
                    tag,
                    selector: buildSelector(el),
                    text_preview: text,
                    rect: { x: r.x, y: r.y, width: r.width, height: r.height },
                    styles,
                    outer_html: outer
                };
            }"#;
            let call_params = serde_json::json!({
                "objectId": object_id,
                "functionDeclaration": fn_decl,
                "returnByValue": true,
            })
            .to_string();
            let shared_call = shared_resolve.clone();
            let call_handler =
                CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |res, out| {
                    if res.is_ok()
                        && let Some(picked) = parse_picked_element_json(&out)
                    {
                        emit(&shared_call, BrowserEvent::ElementPicked(picked));
                    } else {
                        emit(&shared_call, BrowserEvent::ElementPickerCancelled);
                    }
                    Ok(())
                }));
            unsafe {
                let _ = webview_resolve.CallDevToolsProtocolMethod(
                    &HSTRING::from("Runtime.callFunctionOn"),
                    &HSTRING::from(call_params.as_str()),
                    &call_handler,
                );
            }
            Ok(())
        },
    ));
    unsafe {
        let _ = webview.CallDevToolsProtocolMethod(
            &HSTRING::from("DOM.resolveNode"),
            &HSTRING::from(params.as_str()),
            &handler,
        );
    }
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &input[..end])
}

fn parse_cdp_console(json: &str) -> Option<PageDiagnosticEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let kind = match value.get("type").and_then(|v| v.as_str())? {
        "error" | "assert" => DiagnosticKind::ConsoleError,
        "warning" => DiagnosticKind::ConsoleWarn,
        _ => return None,
    };
    let message = value
        .get("args")
        .and_then(|v| v.as_array())
        .map(|args| {
            args.iter()
                .filter_map(|arg| {
                    arg.get("value")
                        .and_then(|v| {
                            v.as_str()
                                .map(str::to_string)
                                .or_else(|| Some(v.to_string()))
                        })
                        .or_else(|| {
                            arg.get("description")
                                .and_then(|v| v.as_str())
                                .map(str::to_string)
                        })
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let message = truncate_utf8(message.trim(), 1024);
    if message.is_empty() {
        return None;
    }
    let source = value.pointer("/stackTrace/callFrames/0").and_then(|frame| {
        let url = frame.get("url").and_then(|v| v.as_str()).unwrap_or("");
        let line = frame
            .get("lineNumber")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            + 1;
        (!url.is_empty()).then(|| format!("{url}:{line}"))
    });
    Some(PageDiagnosticEvent {
        kind,
        message,
        source,
        detail: None,
    })
}

fn parse_cdp_exception(json: &str) -> Option<PageDiagnosticEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let details = value.get("exceptionDetails")?;
    let text = details
        .pointer("/exception/description")
        .and_then(|v| v.as_str())
        .or_else(|| details.get("text").and_then(|v| v.as_str()))
        .unwrap_or("Uncaught exception");
    let source = details
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|url| !url.is_empty())
        .map(|url| {
            let line = details
                .get("lineNumber")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                + 1;
            format!("{url}:{line}")
        });
    let mut lines = text.lines();
    let first = truncate_utf8(lines.next().unwrap_or(text).trim(), 512);
    let rest: String = lines.take(6).collect::<Vec<_>>().join("\n");
    Some(PageDiagnosticEvent {
        kind: DiagnosticKind::Exception,
        message: first,
        source,
        detail: (!rest.is_empty()).then(|| truncate_utf8(&rest, 1536)),
    })
}

fn parse_cdp_network_response(json: &str) -> Option<PageDiagnosticEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let response = value.get("response")?;
    let status = response.get("status").and_then(|v| v.as_u64())?;
    if status < 400 {
        return None;
    }
    let url = response.get("url").and_then(|v| v.as_str()).unwrap_or("");
    let status_text = response
        .get("statusText")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let message = if status_text.is_empty() {
        format!("HTTP {status} {url}")
    } else {
        format!("HTTP {status} {status_text} {url}")
    };
    Some(PageDiagnosticEvent {
        kind: DiagnosticKind::NetworkError,
        message: truncate_utf8(&message, 1024),
        source: (!url.is_empty()).then(|| truncate_utf8(url, 512)),
        detail: None,
    })
}

fn parse_cdp_network_failed(json: &str) -> Option<PageDiagnosticEvent> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    if value
        .get("canceled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return None;
    }
    let error_text = value
        .get("errorText")
        .and_then(|v| v.as_str())
        .unwrap_or("Network request failed");
    let resource_type = value
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("Request");
    Some(PageDiagnosticEvent {
        kind: DiagnosticKind::NetworkError,
        message: truncate_utf8(&format!("{resource_type} failed: {error_text}"), 512),
        source: None,
        detail: None,
    })
}

fn parse_picked_element_json(json: &str) -> Option<PickedElement> {
    let root: serde_json::Value = serde_json::from_str(json).ok()?;
    let payload = root.pointer("/result/value")?;
    if payload.is_null() {
        return None;
    }
    let tag = payload.get("tag")?.as_str()?.to_string();
    let selector = payload.get("selector")?.as_str()?.to_string();
    let text_preview = payload
        .get("text_preview")
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, 160))
        .unwrap_or_default();
    let outer_html = payload
        .get("outer_html")
        .and_then(|v| v.as_str())
        .map(|s| truncate_utf8(s, 600))
        .unwrap_or_default();
    let rect = payload.get("rect").and_then(|r| {
        Some(ElementRect {
            x: r.get("x")?.as_f64()?,
            y: r.get("y")?.as_f64()?,
            width: r.get("width")?.as_f64()?,
            height: r.get("height")?.as_f64()?,
        })
    });
    let styles = payload
        .get("styles")
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|pair| {
                    let arr = pair.as_array()?;
                    Some((
                        arr.first()?.as_str()?.to_string(),
                        arr.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(PickedElement {
        tag,
        selector,
        text_preview,
        rect,
        styles,
        outer_html,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cdp_parsers_extract_console_exception_network_and_element() {
        let console = parse_cdp_console(
            r#"{"type":"error","args":[{"value":"Boom"},{"description":"TypeError"}],"stackTrace":{"callFrames":[{"url":"http://localhost:5173/app.tsx","lineNumber":41}]}}"#,
        )
        .expect("console error");
        assert_eq!(console.kind, DiagnosticKind::ConsoleError);
        assert_eq!(console.message, "Boom TypeError");
        assert_eq!(
            console.source.as_deref(),
            Some("http://localhost:5173/app.tsx:42")
        );
        assert!(parse_cdp_console(r#"{"type":"log","args":[{"value":"ignored"}]}"#).is_none());

        let exc = parse_cdp_exception(
            r#"{"exceptionDetails":{"text":"Uncaught","url":"http://localhost:5173/main.js","lineNumber":9,"exception":{"description":"ReferenceError: x is not defined\n    at main.js:10"}}}"#,
        )
        .expect("exception");
        assert_eq!(exc.kind, DiagnosticKind::Exception);
        assert_eq!(exc.message, "ReferenceError: x is not defined");
        assert_eq!(
            exc.source.as_deref(),
            Some("http://localhost:5173/main.js:10")
        );
        assert!(exc.detail.as_deref().unwrap_or("").contains("main.js:10"));

        let net = parse_cdp_network_response(
            r#"{"response":{"status":500,"statusText":"Internal Server Error","url":"http://localhost:5173/api/orders"}}"#,
        )
        .expect("500 response");
        assert_eq!(net.kind, DiagnosticKind::NetworkError);
        assert!(net.message.contains("500"));
        assert!(
            parse_cdp_network_response(
                r#"{"response":{"status":200,"statusText":"OK","url":"http://localhost:5173/ok"}}"#
            )
            .is_none()
        );

        let picked = parse_picked_element_json(
            r#"{"result":{"value":{"tag":"button","selector":"button.submit","text_preview":"Submit","rect":{"x":10,"y":20,"width":120,"height":36},"styles":[["display","flex"]],"outer_html":"<button class=\"submit\">Submit</button>"}}}"#,
        )
        .expect("picked element");
        assert_eq!(picked.tag, "button");
        assert_eq!(picked.selector, "button.submit");
        assert_eq!(picked.rect.unwrap().width, 120.0);
    }
}
