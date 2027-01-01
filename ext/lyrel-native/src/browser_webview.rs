//! Platform-native browser WebView component boundary (`"lyrel/browser-webview"`).
//!
//! - **Windows (`target_os = "windows"`)**: WebView2 composition controller with dedicated
//!   per-`(route, profile)` `userDataFolder`, optional `--proxy-server=socks5://127.0.0.1:<port>`,
//!   controlled OAuth/payment child popup (`NewWindowRequested` preserving `window.opener` and
//!   `postMessage`), Guest-first keyboard isolation (`AcceleratorKeyPressed`), and zero
//!   privileged `window.nsh` host bridge exposed to guests.
//! - **macOS (`target_os = "macos"`)**: deferred boundary module (`WKWebsiteDataStore(forIdentifier:)`
//!   + `WKWebViewConfiguration.proxyConfigurations`).
//! - **Linux (`target_os = "linux"`)**: deferred boundary module (`WebKitNetworkSession`).

/// Native component specifier consumed by TSX `nativeComponent("lyrel/browser-webview", ...)`.
pub const BROWSER_WEBVIEW_COMPONENT_NAME: &str = "lyrel/browser-webview";

/// Platform registration hook called from `#[native_components(windows)]` at crate root.
#[cfg(target_os = "windows")]
pub fn register_windows_components(components: &nsh_platform_windows::Components) {
    windows_impl::register(components);
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::rc::Rc;

    use nsh_platform_windows::{ComponentContext, Components, NativeComponent, Placement};
    use serde_json::{Value, json};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
        COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
        COREWEBVIEW2_WEB_ERROR_STATUS, ICoreWebView2, ICoreWebView2_2, ICoreWebView2_13,
        ICoreWebView2CompositionController, ICoreWebView2Controller, ICoreWebView2Environment,
        ICoreWebView2Environment3, ICoreWebView2EnvironmentOptions,
        ICoreWebView2NewWindowRequestedEventArgs2, ICoreWebView2Profile2,
    };
    use webview2_com::{
        AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
        CallDevToolsProtocolMethodCompletedHandler, ClearBrowsingDataCompletedHandler,
        CoreWebView2EnvironmentOptions, CreateCoreWebView2CompositionControllerCompletedHandler,
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
        HistoryChangedEventHandler, NavigationCompletedEventHandler,
        NavigationStartingEventHandler, NewWindowRequestedEventHandler, take_pwstr,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::DirectComposition::{
        IDCompositionDesktopDevice, IDCompositionVisual2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect,
        RegisterClassW, SW_SHOW, ShowWindow, WINDOW_EX_STYLE, WM_DESTROY, WM_SIZE, WNDCLASSW,
        WS_OVERLAPPEDWINDOW,
    };
    use windows::core::{BOOL, HRESULT, HSTRING, Interface, PCWSTR, PWSTR};

    use super::BROWSER_WEBVIEW_COMPONENT_NAME;
    use crate::browser_rpc::{
        GuestKeyAction, GuestKeyEvent, KeyEventSource, NewWindowContext, NewWindowDecision,
        classify_key_event, classify_new_window, decode_cdp_screenshot_result,
        decode_execute_script_result, describe_web_error_status, is_allowed_navigation_scheme,
    };

    const VK_L: u32 = 0x4C;
    const VK_R: u32 = 0x52;
    const VK_T: u32 = 0x54;
    const POPUP_CLASS_NAME: &str = "LyrelBrowserOAuthPopup";

    #[cfg(target_env = "msvc")]
    #[link(name = "WebView2LoaderStatic", kind = "static")]
    unsafe extern "system" {
        #[link_name = "CreateCoreWebView2EnvironmentWithOptions"]
        fn create_webview2_environment(
            browser_folder: PCWSTR,
            user_data_folder: PCWSTR,
            options: *mut std::ffi::c_void,
            handler: *mut std::ffi::c_void,
        ) -> HRESULT;
    }

    #[cfg(not(target_env = "msvc"))]
    unsafe fn create_webview2_environment(
        browser_folder: PCWSTR,
        user_data_folder: PCWSTR,
        options: *mut std::ffi::c_void,
        handler: *mut std::ffi::c_void,
    ) -> HRESULT {
        use windows::Win32::Foundation::E_NOINTERFACE;
        use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
        use windows::core::{s, w};

        type CreateFn = unsafe extern "system" fn(
            PCWSTR,
            PCWSTR,
            *mut std::ffi::c_void,
            *mut std::ffi::c_void,
        ) -> HRESULT;

        unsafe {
            let Ok(module) = LoadLibraryW(w!("WebView2Loader.dll")) else {
                return E_NOINTERFACE;
            };
            let Some(proc) = GetProcAddress(module, s!("CreateCoreWebView2EnvironmentWithOptions"))
            else {
                return E_NOINTERFACE;
            };
            let create: CreateFn = std::mem::transmute(proc);
            create(browser_folder, user_data_folder, options, handler)
        }
    }

    type EnvCallback = Box<dyn FnOnce(Result<ICoreWebView2Environment, String>)>;

    enum EnvSlot {
        Pending(Vec<EnvCallback>),
        Ready(ICoreWebView2Environment),
        Failed(String),
    }

    thread_local! {
        /// Cached WebView2 environments keyed by `(userDataFolder, additionalBrowserArgs)`.
        /// Ensures profiles stay strictly isolated while sharing one process per `(route, profile)`.
        static ENV_CACHE: RefCell<HashMap<(String, String), EnvSlot>> = RefCell::default();
        static POPUP_CLASS_REGISTERED: Cell<bool> = const { Cell::new(false) };
    }

    fn with_env(
        user_data_folder: &str,
        proxy_port: Option<u16>,
        cb: impl FnOnce(Result<ICoreWebView2Environment, String>) + 'static,
    ) {
        let extra_args = proxy_port
            .map(|p| format!("--proxy-server=socks5://127.0.0.1:{p}"))
            .unwrap_or_default();
        let key = (user_data_folder.to_owned(), extra_args.clone());

        let cached = ENV_CACHE.with(|cache| match cache.borrow().get(&key) {
            Some(EnvSlot::Ready(env)) => Some(Ok(env.clone())),
            Some(EnvSlot::Failed(err)) => Some(Err(err.clone())),
            _ => None,
        });
        if let Some(env) = cached {
            cb(env);
            return;
        }

        let start = ENV_CACHE.with(|cache| {
            let mut map = cache.borrow_mut();
            if let Some(EnvSlot::Pending(waiters)) = map.get_mut(&key) {
                waiters.push(Box::new(cb));
                false
            } else {
                map.insert(key.clone(), EnvSlot::Pending(vec![Box::new(cb)]));
                true
            }
        });
        if !start {
            return;
        }

        let finish_key = key.clone();
        let handler =
            CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(move |res, env| {
                let outcome = match (res, env) {
                    (Ok(()), Some(e)) => Ok(e),
                    (Err(err), _) => Err(format!("CreateCoreWebView2Environment failed: {err}")),
                    (Ok(()), None) => Err("CreateCoreWebView2Environment returned null".to_owned()),
                };
                let waiters = ENV_CACHE.with(|cache| {
                    let mut map = cache.borrow_mut();
                    let next = match &outcome {
                        Ok(e) => EnvSlot::Ready(e.clone()),
                        Err(msg) => EnvSlot::Failed(msg.clone()),
                    };
                    match map.insert(finish_key.clone(), next) {
                        Some(EnvSlot::Pending(w)) => w,
                        _ => Vec::new(),
                    }
                });
                for waiter in waiters {
                    waiter(outcome.clone());
                }
                Ok(())
            }));

        let options_iface: Option<ICoreWebView2EnvironmentOptions> = if !extra_args.is_empty() {
            let opts = CoreWebView2EnvironmentOptions::default();
            // SAFETY: single-threaded UI initialization before passing options COM ptr to loader.
            unsafe { opts.set_additional_browser_arguments(extra_args) };
            let iface: ICoreWebView2EnvironmentOptions = opts.into();
            Some(iface)
        } else {
            None
        };

        let folder_wide = HSTRING::from(user_data_folder);
        let hr = unsafe {
            create_webview2_environment(
                PCWSTR::null(),
                PCWSTR(folder_wide.as_ptr()),
                options_iface
                    .as_ref()
                    .map_or(std::ptr::null_mut(), Interface::as_raw),
                Interface::as_raw(&handler),
            )
        };
        if hr.is_err() {
            let msg = format!(
                "CreateCoreWebView2EnvironmentWithOptions failed: 0x{:08X}",
                hr.0 as u32
            );
            let waiters = ENV_CACHE.with(|cache| {
                let mut map = cache.borrow_mut();
                match map.insert(key, EnvSlot::Failed(msg.clone())) {
                    Some(EnvSlot::Pending(w)) => w,
                    _ => Vec::new(),
                }
            });
            for waiter in waiters {
                waiter(Err(msg.clone()));
            }
        }
    }

    struct PopupEntry {
        hwnd: HWND,
        controller: Option<ICoreWebView2Controller>,
    }

    impl Drop for PopupEntry {
        fn drop(&mut self) {
            if let Some(ctrl) = self.controller.take() {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if !self.hwnd.0.is_null() {
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    unsafe extern "system" fn popup_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_SIZE | WM_DESTROY => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn ensure_popup_class_registered() {
        POPUP_CLASS_REGISTERED.with(|done| {
            if done.get() {
                return;
            }
            let name = HSTRING::from(POPUP_CLASS_NAME);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(popup_wndproc),
                lpszClassName: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            unsafe {
                let _ = RegisterClassW(&wc);
            }
            done.set(true);
        });
    }

    fn is_vk_down(vk: u16) -> bool {
        unsafe { (GetKeyState(i32::from(vk)) as u16 & 0x8000) != 0 }
    }

    fn vk_to_key_name(vk: u32) -> Option<&'static str> {
        match vk {
            VK_T => Some("t"),
            VK_L => Some("l"),
            VK_R => Some("r"),
            _ => None,
        }
    }

    struct BrowserInner {
        ctx: ComponentContext,
        profile_id: RefCell<String>,
        partition_dir: RefCell<Option<String>>,
        proxy_port: Cell<Option<u16>>,
        pending_url: RefCell<Option<String>>,
        last_url: RefCell<Option<String>>,
        last_placement: Cell<Option<Placement>>,
        host_hwnd: Cell<HWND>,
        host_hwnd_owned: Cell<bool>,
        generation: Cell<u64>,
        started: Cell<bool>,
        closed: Cell<bool>,
        env: RefCell<Option<ICoreWebView2Environment>>,
        outer_visual: RefCell<Option<IDCompositionVisual2>>,
        visual: RefCell<Option<IDCompositionVisual2>>,
        composition: RefCell<Option<ICoreWebView2CompositionController>>,
        controller: RefCell<Option<ICoreWebView2Controller>>,
        webview: RefCell<Option<ICoreWebView2>>,
        popups: RefCell<Vec<Rc<RefCell<PopupEntry>>>>,
    }

    impl BrowserInner {
        fn apply_placement(&self, placement: Option<Placement>) {
            self.last_placement.set(placement);
            match placement {
                Some(p) => {
                    if let Some(inner) = self.visual.borrow().as_ref() {
                        unsafe {
                            let _ = inner.SetTransform2(&p.matrix);
                        }
                    }
                    if let Some(outer) = self.outer_visual.borrow().as_ref() {
                        unsafe {
                            let _ = outer.SetClip2(&p.clip);
                        }
                    }
                    if let Some(ctrl) = self.controller.borrow().as_ref() {
                        let rect = RECT {
                            left: 0,
                            top: 0,
                            right: p.size.0.max(1),
                            bottom: p.size.1.max(1),
                        };
                        unsafe {
                            let _ = ctrl.SetBounds(rect);
                            let _ = ctrl.SetIsVisible(true);
                        }
                    }
                }
                None => {
                    if let Some(ctrl) = self.controller.borrow().as_ref() {
                        unsafe {
                            let _ = ctrl.SetIsVisible(false);
                        }
                    }
                }
            }
        }

        fn reset_controller_for_switch(&self) {
            self.generation.set(self.generation.get().wrapping_add(1));
            self.started.set(false);
            self.popups.borrow_mut().clear();
            *self.webview.borrow_mut() = None;
            if let Some(comp) = self.composition.borrow_mut().take() {
                unsafe {
                    let _ = comp.SetRootVisualTarget(None::<&windows::core::IUnknown>);
                }
            }
            if let Some(ctrl) = self.controller.borrow_mut().take() {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            if self.pending_url.borrow().is_none()
                && let Some(prev) = self.last_url.borrow().clone()
            {
                *self.pending_url.borrow_mut() = Some(prev);
            }
        }

        fn ensure_host_window(&self) -> Result<HWND, String> {
            let existing = self.host_hwnd.get();
            if !existing.0.is_null() {
                return Ok(existing);
            }
            if let Some(hwnd) = nsh_platform_windows::presenting_window()
                && !hwnd.0.is_null()
            {
                self.host_hwnd.set(hwnd);
                self.host_hwnd_owned.set(false);
                return Ok(hwnd);
            }
            ensure_popup_class_registered();
            let class_name = HSTRING::from(POPUP_CLASS_NAME);
            let title = HSTRING::from("LyrelWebView2Host");
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    windows::Win32::UI::WindowsAndMessaging::WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .map_err(|err| format!("CreateWindowExW for WebView2 host failed: {err}"))?;
            self.host_hwnd.set(hwnd);
            self.host_hwnd_owned.set(true);
            Ok(hwnd)
        }

        fn maybe_start(self: &Rc<Self>) {
            if self.started.get() || self.closed.get() {
                return;
            }
            let Some(visual) = self.visual.borrow().clone() else {
                return;
            };
            let folder = self.partition_dir.borrow().clone().unwrap_or_default();
            if folder.is_empty() {
                return;
            }
            self.started.set(true);
            let expected_gen = self.generation.get();
            let weak = Rc::downgrade(self);
            let proxy_port = self.proxy_port.get();
            with_env(&folder, proxy_port, move |env| {
                let Some(inner) = weak.upgrade() else { return };
                if inner.closed.get() || inner.generation.get() != expected_gen {
                    return;
                }
                let env = match env {
                    Ok(env) => env,
                    Err(message) => {
                        inner.ctx.emit(
                            "error",
                            json!({
                                "code": "webview2_env_unavailable",
                                "message": message
                            }),
                        );
                        return;
                    }
                };
                inner.on_env_ready(env, visual, expected_gen);
            });
        }

        fn on_env_ready(
            self: &Rc<Self>,
            env: ICoreWebView2Environment,
            visual: IDCompositionVisual2,
            expected_gen: u64,
        ) {
            if self.closed.get() || self.generation.get() != expected_gen {
                return;
            }
            *self.env.borrow_mut() = Some(env.clone());
            let Ok(env3) = env.cast::<ICoreWebView2Environment3>() else {
                self.ctx.emit(
                    "error",
                    json!({
                        "code": "webview2_env3_unavailable",
                        "message": "WebView2 runtime does not support composition controllers"
                    }),
                );
                return;
            };

            let parent_hwnd = match self.ensure_host_window() {
                Ok(hwnd) => hwnd,
                Err(message) => {
                    self.ctx.emit(
                        "error",
                        json!({
                            "code": "webview2_host_window_failed",
                            "message": message
                        }),
                    );
                    return;
                }
            };

            let weak = Rc::downgrade(self);
            let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(
                Box::new(move |res, comp| {
                    let Some(inner) = weak.upgrade() else {
                        return Ok(());
                    };
                    if inner.closed.get() || inner.generation.get() != expected_gen {
                        if let Some(comp) = comp
                            && let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>()
                        {
                            unsafe {
                                let _ = ctrl.Close();
                            }
                        }
                        return Ok(());
                    }
                    let comp = match (res, comp) {
                        (Ok(()), Some(comp)) => comp,
                        (Err(err), _) => {
                            inner.ctx.emit(
                                "error",
                                json!({
                                    "code": "webview2_controller_failed",
                                    "message": format!("CreateCoreWebView2CompositionController callback failed: {err}")
                                }),
                            );
                            return Ok(());
                        }
                        (Ok(()), None) => {
                            inner.ctx.emit(
                                "error",
                                json!({
                                    "code": "webview2_controller_failed",
                                    "message": "CreateCoreWebView2CompositionController returned null"
                                }),
                            );
                            return Ok(());
                        }
                    };
                    inner.on_controller_ready(comp, visual.clone(), expected_gen);
                    Ok(())
                }),
            );

            if let Err(err) =
                unsafe { env3.CreateCoreWebView2CompositionController(parent_hwnd, &handler) }
            {
                self.ctx.emit(
                    "error",
                    json!({
                        "code": "webview2_controller_failed",
                        "message": format!("CreateCoreWebView2CompositionController failed: {err}")
                    }),
                );
            }
        }

        fn on_controller_ready(
            self: &Rc<Self>,
            comp: ICoreWebView2CompositionController,
            visual: IDCompositionVisual2,
            expected_gen: u64,
        ) {
            if self.closed.get() || self.generation.get() != expected_gen {
                if let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>() {
                    unsafe {
                        let _ = ctrl.Close();
                    }
                }
                return;
            }

            if let Err(err) = unsafe { comp.SetRootVisualTarget(&visual) } {
                self.ctx.emit(
                    "error",
                    json!({
                        "code": "webview2_visual_target_failed",
                        "message": format!("SetRootVisualTarget failed: {err}")
                    }),
                );
                return;
            }
            let Ok(ctrl) = comp.cast::<ICoreWebView2Controller>() else {
                self.ctx.emit(
                    "error",
                    json!({
                        "code": "webview2_controller_cast_failed",
                        "message": "Failed to cast ICoreWebView2Controller"
                    }),
                );
                return;
            };
            let Ok(webview) = (unsafe { ctrl.CoreWebView2() }) else {
                self.ctx.emit(
                    "error",
                    json!({
                        "code": "webview2_core_failed",
                        "message": "Failed to acquire ICoreWebView2 instance"
                    }),
                );
                return;
            };

            // Enforce ZERO privileged host IPC or window.nsh bridge on guest pages.
            if let Ok(settings) = unsafe { webview.Settings() } {
                unsafe {
                    let _ = settings.SetIsWebMessageEnabled(false);
                    let _ = settings.SetIsStatusBarEnabled(false);
                }
            }

            let console_hook = HSTRING::from(CONSOLE_CAPTURE_INIT_SCRIPT);
            let console_handler =
                AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| {
                    Ok(())
                }));
            unsafe {
                let _ = webview.AddScriptToExecuteOnDocumentCreated(
                    PCWSTR(console_hook.as_ptr()),
                    &console_handler,
                );
            }

            self.wire_navigation_and_popup(&webview);
            self.wire_keyboard_isolation(&ctrl);

            *self.composition.borrow_mut() = Some(comp);
            *self.controller.borrow_mut() = Some(ctrl);
            *self.webview.borrow_mut() = Some(webview.clone());

            self.apply_placement(self.last_placement.get());
            self.ctx.redraw();

            self.ctx.emit(
                "ready",
                json!({ "profileId": self.profile_id.borrow().clone() }),
            );

            if let Some(url) = self.pending_url.borrow_mut().take() {
                self.navigate(&url);
            }
        }

        fn wire_navigation_and_popup(self: &Rc<Self>, webview: &ICoreWebView2) {
            let mut token = 0i64;

            let weak_nav = Rc::downgrade(self);
            let nav_start = NavigationStartingEventHandler::create(Box::new(move |wv, args| {
                let (Some(inner), Some(args)) = (weak_nav.upgrade(), args) else {
                    return Ok(());
                };
                let mut uri_ptr = PWSTR::null();
                let uri = unsafe { args.Uri(&mut uri_ptr).map(|()| take_pwstr(uri_ptr)) }
                    .unwrap_or_default();
                if !is_allowed_navigation_scheme(&uri) {
                    unsafe {
                        let _ = args.SetCancel(true);
                    }
                    inner.ctx.emit(
                        "blockedNavigation",
                        json!({
                            "url": uri,
                            "reason": "disallowed_url_scheme",
                            "profileId": inner.profile_id.borrow().clone()
                        }),
                    );
                } else {
                    let (can_back, can_fwd) = wv
                        .as_ref()
                        .map_or((false, false), read_history_flags);
                    inner.ctx.emit(
                        "navigationStateChange",
                        json!({
                            "url": uri,
                            "loading": true,
                            "canGoBack": can_back,
                            "canGoForward": can_fwd,
                            "profileId": inner.profile_id.borrow().clone()
                        }),
                    );
                }
                Ok(())
            }));

            let weak_hist = Rc::downgrade(self);
            let history_changed = HistoryChangedEventHandler::create(Box::new(move |wv, _| {
                let Some(inner) = weak_hist.upgrade() else {
                    return Ok(());
                };
                let (url, can_back, can_fwd) = wv.as_ref().map_or_else(
                    || (String::new(), false, false),
                    |w| {
                        let (b, f) = read_history_flags(w);
                        (read_source_url(w), b, f)
                    },
                );
                inner.ctx.emit(
                    "navigationStateChange",
                    json!({
                        "url": url,
                        "canGoBack": can_back,
                        "canGoForward": can_fwd,
                        "profileId": inner.profile_id.borrow().clone()
                    }),
                );
                Ok(())
            }));

            let weak_done = Rc::downgrade(self);
            let nav_done = NavigationCompletedEventHandler::create(Box::new(move |wv, args| {
                let Some(inner) = weak_done.upgrade() else {
                    return Ok(());
                };
                let mut ok = BOOL::default();
                let mut err_status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                if let Some(args) = args {
                    let _ = unsafe { args.IsSuccess(&mut ok) };
                    let _ = unsafe { args.WebErrorStatus(&mut err_status) };
                }
                let (url, can_back, can_fwd) = wv.as_ref().map_or_else(
                    || (String::new(), false, false),
                    |w| {
                        let (b, f) = read_history_flags(w);
                        (read_source_url(w), b, f)
                    },
                );
                let error_msg = if ok.as_bool() {
                    None
                } else {
                    describe_web_error_status(err_status.0, &url)
                };
                inner.ctx.emit(
                    "navigationStateChange",
                    json!({
                        "url": url,
                        "ok": ok.as_bool(),
                        "loading": false,
                        "canGoBack": can_back,
                        "canGoForward": can_fwd,
                        "error": error_msg,
                        "profileId": inner.profile_id.borrow().clone()
                    }),
                );
                Ok(())
            }));

            let weak_popup = Rc::downgrade(self);
            let new_window = NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                let (Some(inner), Some(args)) = (weak_popup.upgrade(), args) else {
                    return Ok(());
                };
                let mut uri_ptr = PWSTR::null();
                let uri = unsafe { args.Uri(&mut uri_ptr).map(|()| take_pwstr(uri_ptr)) }
                    .unwrap_or_default();
                let mut is_user = BOOL::default();
                let _ = unsafe { args.IsUserInitiated(&mut is_user) };

                let mut has_popup_features = false;
                let mut feat_w = None;
                let mut feat_h = None;
                if let Ok(features) = unsafe { args.WindowFeatures() } {
                    let mut has_size = BOOL::default();
                    let mut has_pos = BOOL::default();
                    let mut toolbar = BOOL(1);
                    let mut menubar = BOOL(1);
                    let mut status = BOOL(1);
                    let _ = unsafe { features.HasSize(&mut has_size) };
                    let _ = unsafe { features.HasPosition(&mut has_pos) };
                    let _ = unsafe { features.ShouldDisplayToolbar(&mut toolbar) };
                    let _ = unsafe { features.ShouldDisplayMenuBar(&mut menubar) };
                    let _ = unsafe { features.ShouldDisplayStatus(&mut status) };
                    if has_size.as_bool() {
                        let mut w = 0u32;
                        let mut h = 0u32;
                        if unsafe { features.Width(&mut w) }.is_ok() && w > 0 {
                            feat_w = Some(w);
                        }
                        if unsafe { features.Height(&mut h) }.is_ok() && h > 0 {
                            feat_h = Some(h);
                        }
                    }
                    has_popup_features = has_size.as_bool()
                        || has_pos.as_bool()
                        || !toolbar.as_bool()
                        || !menubar.as_bool()
                        || !status.as_bool();
                }

                let target_name = args
                    .cast::<ICoreWebView2NewWindowRequestedEventArgs2>()
                    .ok()
                    .and_then(|a2| {
                        let mut ptr = PWSTR::null();
                        unsafe { a2.Name(&mut ptr).map(|()| take_pwstr(ptr)) }.ok()
                    });

                let features_str = match (feat_w, feat_h) {
                    (Some(w), Some(h)) => Some(format!("width={w},height={h}")),
                    (Some(w), None) => Some(format!("width={w}")),
                    (None, Some(h)) => Some(format!("height={h}")),
                    (None, None) => None,
                };

                let decision = classify_new_window(&NewWindowContext {
                    url: &uri,
                    name: target_name.as_deref(),
                    has_user_gesture: is_user.as_bool(),
                    shift_key: is_vk_down(VK_SHIFT.0),
                    is_post: false,
                    has_popup_features,
                    window_features: features_str.as_deref(),
                });

                match decision {
                    NewWindowDecision::Block { reason, url } => {
                        unsafe {
                            let _ = args.SetHandled(true);
                        }
                        inner.ctx.emit(
                            "blockedNavigation",
                            json!({
                                "url": url,
                                "reason": reason,
                                "profileId": inner.profile_id.borrow().clone()
                            }),
                        );
                    }
                    NewWindowDecision::OpenTab { url } => {
                        unsafe {
                            let _ = args.SetHandled(true);
                        }
                        inner.ctx.emit(
                            "openTab",
                            json!({
                                "url": url,
                                "profileId": inner.profile_id.borrow().clone()
                            }),
                        );
                    }
                    NewWindowDecision::OpenPopup {
                        url,
                        width,
                        height,
                        target_name,
                    } => {
                        let Some(env) = inner.env.borrow().clone() else {
                            unsafe {
                                let _ = args.SetHandled(true);
                            }
                            return Ok(());
                        };
                        let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
                            unsafe {
                                let _ = args.SetHandled(true);
                            }
                            return Ok(());
                        };
                        inner.open_controlled_popup(
                            env,
                            args,
                            deferral,
                            url,
                            width,
                            height,
                            target_name,
                        );
                    }
                }
                Ok(())
            }));

            unsafe {
                let _ = webview.add_NavigationStarting(&nav_start, &mut token);
                let _ = webview.add_HistoryChanged(&history_changed, &mut token);
                let _ = webview.add_NavigationCompleted(&nav_done, &mut token);
                let _ = webview.add_NewWindowRequested(&new_window, &mut token);
            }
        }

        #[allow(clippy::too_many_arguments)]
        fn open_controlled_popup(
            self: &Rc<Self>,
            env: ICoreWebView2Environment,
            args: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2NewWindowRequestedEventArgs,
            deferral: webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Deferral,
            url: String,
            width: Option<u32>,
            height: Option<u32>,
            target_name: Option<String>,
        ) {
            ensure_popup_class_registered();
            let class_name = HSTRING::from(POPUP_CLASS_NAME);
            let title = HSTRING::from(target_name.as_deref().unwrap_or("Sign in"));
            let w = width.unwrap_or(520).clamp(320, 1400) as i32;
            let h = height.unwrap_or(680).clamp(320, 1000) as i32;

            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_OVERLAPPEDWINDOW,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    w,
                    h,
                    None,
                    None,
                    None,
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                unsafe {
                    let _ = args.SetHandled(true);
                    let _ = deferral.Complete();
                }
                return;
            };
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }

            let entry = Rc::new(RefCell::new(PopupEntry {
                hwnd,
                controller: None,
            }));
            self.popups.borrow_mut().push(Rc::clone(&entry));

            let weak = Rc::downgrade(self);
            let popup_entry = Rc::clone(&entry);
            let handler =
                CreateCoreWebView2ControllerCompletedHandler::create(Box::new(move |res, ctrl| {
                    if let (Ok(()), Some(ctrl)) = (res, ctrl) {
                        let mut rect = RECT::default();
                        unsafe {
                            let _ = GetClientRect(hwnd, &mut rect);
                            let _ = ctrl.SetBounds(rect);
                            let _ = ctrl.SetIsVisible(true);
                        }
                        if let Some(inner) = weak.upgrade() {
                            if let Ok(wv) = unsafe { ctrl.CoreWebView2() } {
                                if let Ok(settings) = unsafe { wv.Settings() } {
                                    unsafe {
                                        let _ = settings.SetIsWebMessageEnabled(false);
                                        let _ = settings.SetIsStatusBarEnabled(false);
                                    }
                                }
                                inner.wire_navigation_and_popup(&wv);
                                inner.wire_keyboard_isolation(&ctrl);
                                unsafe {
                                    let _ = args.SetNewWindow(&wv);
                                    let _ = args.SetHandled(true);
                                }
                            } else {
                                unsafe {
                                    let _ = args.SetHandled(true);
                                }
                            }
                            popup_entry.borrow_mut().controller = Some(ctrl);
                            inner.ctx.emit(
                                "popupOpened",
                                json!({
                                    "url": url,
                                    "targetName": target_name,
                                    "profileId": inner.profile_id.borrow().clone()
                                }),
                            );
                        } else {
                            unsafe {
                                let _ = ctrl.Close();
                                let _ = args.SetHandled(true);
                            }
                        }
                    } else {
                        unsafe {
                            let _ = args.SetHandled(true);
                        }
                    }
                    unsafe {
                        let _ = deferral.Complete();
                    }
                    Ok(())
                }));

            let _ = unsafe { env.CreateCoreWebView2Controller(hwnd, &handler) };
        }

        fn wire_keyboard_isolation(self: &Rc<Self>, controller: &ICoreWebView2Controller) {
            let mut token = 0i64;
            let weak = Rc::downgrade(self);
            let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let (Some(inner), Some(args)) = (weak.upgrade(), args) else {
                    return Ok(());
                };
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let mut vk = 0u32;
                let mut status = COREWEBVIEW2_PHYSICAL_KEY_STATUS::default();
                if unsafe { args.KeyEventKind(&mut kind) }.is_err()
                    || unsafe { args.VirtualKey(&mut vk) }.is_err()
                    || unsafe { args.PhysicalKeyStatus(&mut status) }.is_err()
                {
                    return Ok(());
                }
                if !matches!(
                    kind,
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                ) || status.WasKeyDown.as_bool()
                {
                    return Ok(());
                }
                let Some(key_name) = vk_to_key_name(vk) else {
                    return Ok(());
                };
                let action = classify_key_event(&GuestKeyEvent {
                    key: key_name,
                    ctrl: is_vk_down(VK_CONTROL.0),
                    meta: is_vk_down(VK_LWIN.0) || is_vk_down(VK_RWIN.0),
                    alt: is_vk_down(VK_MENU.0) || status.IsMenuKeyDown.as_bool(),
                    shift: is_vk_down(VK_SHIFT.0),
                    source: KeyEventSource::User,
                });
                if let GuestKeyAction::ShellShortcut(shortcut) = action {
                    unsafe {
                        let _ = args.SetHandled(true);
                    }
                    inner.ctx.emit(
                        "shellShortcut",
                        json!({
                            "shortcut": shortcut.as_str(),
                            "profileId": inner.profile_id.borrow().clone()
                        }),
                    );
                }
                Ok(())
            }));
            unsafe {
                let _ = controller.add_AcceleratorKeyPressed(&handler, &mut token);
            }
        }

        fn navigate(&self, url: &str) {
            if !is_allowed_navigation_scheme(url) {
                self.ctx.emit(
                    "blockedNavigation",
                    json!({
                        "url": url,
                        "reason": "disallowed_url_scheme",
                        "profileId": self.profile_id.borrow().clone()
                    }),
                );
                return;
            }
            *self.last_url.borrow_mut() = Some(url.to_owned());
            if let Some(wv) = self.webview.borrow().as_ref() {
                let wide = HSTRING::from(url);
                unsafe {
                    let _ = wv.Navigate(PCWSTR(wide.as_ptr()));
                }
            } else {
                *self.pending_url.borrow_mut() = Some(url.to_owned());
            }
        }

        fn handle_command(&self, name: &str, args: &Value) {
            let request_id = args.get("requestId").and_then(Value::as_str).unwrap_or("");
            let browser_id = args
                .get("browserId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            match name {
                "navigate" => {
                    let Some(url) = args.get("url").and_then(Value::as_str) else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "navigate",
                            "invalid_browser_url",
                            "navigate requires a string 'url'",
                        );
                        return;
                    };
                    if !is_allowed_navigation_scheme(url) {
                        self.ctx.emit(
                            "blockedNavigation",
                            json!({
                                "url": url,
                                "reason": "disallowed_url_scheme",
                                "profileId": self.profile_id.borrow().clone()
                            }),
                        );
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "navigate",
                            "invalid_browser_url",
                            "Browser navigation only supports http, https, or about:blank URLs.",
                        );
                        return;
                    }
                    self.navigate(url);
                    emit_cmd_ok(
                        &self.ctx,
                        request_id,
                        "navigate",
                        json!({
                            "command": "navigate",
                            "browserId": browser_id,
                            "url": url,
                        }),
                    );
                }
                "back" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "back",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let (can_back, _) = read_history_flags(&wv);
                    if !can_back && !request_id.starts_with("ui-") {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "back",
                            "browser_denied",
                            "There is nothing to go back to.",
                        );
                        return;
                    }
                    let res = unsafe { wv.GoBack() };
                    if res.is_ok() {
                        emit_cmd_ok(
                            &self.ctx,
                            request_id,
                            "back",
                            json!({ "command": "back", "browserId": browser_id }),
                        );
                    } else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "back",
                            "browser_automation_failed",
                            "GoBack failed",
                        );
                    }
                }
                "forward" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "forward",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let (_, can_fwd) = read_history_flags(&wv);
                    if !can_fwd && !request_id.starts_with("ui-") {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "forward",
                            "browser_denied",
                            "There is nothing to go forward to.",
                        );
                        return;
                    }
                    let res = unsafe { wv.GoForward() };
                    if res.is_ok() {
                        emit_cmd_ok(
                            &self.ctx,
                            request_id,
                            "forward",
                            json!({ "command": "forward", "browserId": browser_id }),
                        );
                    } else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "forward",
                            "browser_automation_failed",
                            "GoForward failed",
                        );
                    }
                }
                "reload" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "reload",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let res = unsafe { wv.Reload() };
                    if res.is_ok() {
                        emit_cmd_ok(
                            &self.ctx,
                            request_id,
                            "reload",
                            json!({ "command": "reload", "browserId": browser_id }),
                        );
                    } else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "reload",
                            "browser_automation_failed",
                            "Reload failed",
                        );
                    }
                }
                "stop" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "stop",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let _ = unsafe { wv.Stop() };
                    let (can_back, can_fwd) = read_history_flags(&wv);
                    self.ctx.emit(
                        "navigationStateChange",
                        json!({
                            "url": read_source_url(&wv),
                            "loading": false,
                            "canGoBack": can_back,
                            "canGoForward": can_fwd,
                            "profileId": self.profile_id.borrow().clone()
                        }),
                    );
                    emit_cmd_ok(
                        &self.ctx,
                        request_id,
                        "stop",
                        json!({ "command": "stop", "browserId": browser_id }),
                    );
                }
                "clearProfileData" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "clearProfileData",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    if let Ok(wv13) = wv.cast::<ICoreWebView2_13>()
                        && let Ok(profile) = unsafe { wv13.Profile() }
                        && let Ok(profile2) = profile.cast::<ICoreWebView2Profile2>()
                    {
                        let ctx = self.ctx.clone();
                        let req = request_id.to_owned();
                        let handler =
                            ClearBrowsingDataCompletedHandler::create(Box::new(move |res| {
                                ctx.emit(
                                    "commandResult",
                                    json!({
                                        "requestId": req,
                                        "command": "clearProfileData",
                                        "ok": res.is_ok()
                                    }),
                                );
                                Ok(())
                            }));
                        unsafe {
                            let _ = profile2.ClearBrowsingDataAll(&handler);
                        }
                    } else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "clearProfileData",
                            "browser_unsupported",
                            "WebView2 profile clearing interface unavailable",
                        );
                    }
                }
                "keypress" => {
                    // Strictly scoped to this target WebView via CDP; marked source="agent".
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "keypress",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                    let ref_opt = args.get("ref").and_then(Value::as_str);
                    let modifiers = parse_cdp_modifiers(args.get("modifiers"));
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let key_owned = key.to_owned();
                    let bid = browser_id.clone();

                    let dispatch_key = move |wv: ICoreWebView2| {
                        let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "keypress",
                                "browser_unsupported",
                                "WebView2 CDP interface unavailable",
                            );
                            return;
                        };
                        let down_params = json!({
                            "type": "keyDown",
                            "key": key_owned,
                            "modifiers": modifiers,
                        })
                        .to_string();
                        let up_params = json!({
                            "type": "keyUp",
                            "key": key_owned,
                            "modifiers": modifiers,
                        })
                        .to_string();
                        let method = HSTRING::from("Input.dispatchKeyEvent");
                        let down_w = HSTRING::from(down_params);
                        let ctx_d = ctx.clone();
                        let req_d = req.clone();
                        let key_d = key_owned.clone();
                        let bid_d = bid.clone();
                        let wv2_up = wv2.clone();
                        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                            move |res, _| {
                                if res.is_err() {
                                    ctx_d.emit(
                                        "commandResult",
                                        json!({
                                            "requestId": req_d,
                                            "command": "keypress",
                                            "source": KeyEventSource::Agent.as_str(),
                                            "ok": false,
                                            "error": { "code": "browser_automation_failed", "message": "keyDown failed" }
                                        }),
                                    );
                                    return Ok(());
                                }
                                let up_method = HSTRING::from("Input.dispatchKeyEvent");
                                let up_w = HSTRING::from(up_params.as_str());
                                let ctx_up = ctx_d.clone();
                                let req_up = req_d.clone();
                                let key_up = key_d.clone();
                                let bid_up = bid_d.clone();
                                let up_handler = CallDevToolsProtocolMethodCompletedHandler::create(
                                    Box::new(move |up_res, _| {
                                        if up_res.is_ok() {
                                            ctx_up.emit(
                                                "commandResult",
                                                json!({
                                                    "requestId": req_up,
                                                    "command": "keypress",
                                                    "source": KeyEventSource::Agent.as_str(),
                                                    "ok": true,
                                                    "result": {
                                                        "command": "keypress",
                                                        "browserId": bid_up,
                                                        "key": key_up
                                                    }
                                                }),
                                            );
                                        } else {
                                            ctx_up.emit(
                                                "commandResult",
                                                json!({
                                                    "requestId": req_up,
                                                    "command": "keypress",
                                                    "source": KeyEventSource::Agent.as_str(),
                                                    "ok": false,
                                                    "error": { "code": "browser_automation_failed", "message": "keyUp failed" }
                                                }),
                                            );
                                        }
                                        Ok(())
                                    }),
                                );
                                unsafe {
                                    let _ = wv2_up.CallDevToolsProtocolMethod(
                                        PCWSTR(up_method.as_ptr()),
                                        PCWSTR(up_w.as_ptr()),
                                        &up_handler,
                                    );
                                }
                                Ok(())
                            },
                        ));
                        unsafe {
                            let _ = wv2.CallDevToolsProtocolMethod(
                                PCWSTR(method.as_ptr()),
                                PCWSTR(down_w.as_ptr()),
                                &handler,
                            );
                        }
                    };

                    if let Some(ref_id) = ref_opt.map(ToOwned::to_owned) {
                        let focus_script = build_focus_ref_script(&ref_id);
                        let ctx_f = self.ctx.clone();
                        let req_f = request_id.to_owned();
                        let wv_f = wv.clone();
                        exec_script_json(&wv, &focus_script, move |res| match res {
                            Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                                emit_cmd_err(
                                    &ctx_f,
                                    &req_f,
                                    "keypress",
                                    "browser_stale_ref",
                                    &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                                );
                            }
                            Ok(_) => dispatch_key(wv_f),
                            Err(msg) => emit_cmd_err(&ctx_f, &req_f, "keypress", "browser_automation_failed", &msg),
                        });
                    } else {
                        dispatch_key(wv);
                    }
                }
                "evaluate" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "evaluate",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let func_source = args.get("function").and_then(Value::as_str);
                    let script_source = args.get("script").and_then(Value::as_str);
                    let ref_opt = args.get("ref").and_then(Value::as_str);
                    let exec_code = if let Some(func) = func_source {
                        build_evaluate_function_script(func, ref_opt)
                    } else {
                        script_source.unwrap_or("null").to_owned()
                    };
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    let is_function_mode = func_source.is_some();
                    exec_script_json(&wv, &exec_code, move |res| match res {
                        Ok(val) => {
                            if is_function_mode {
                                if val.get("staleRef").and_then(Value::as_bool) == Some(true) {
                                    emit_cmd_err(
                                        &ctx,
                                        &req,
                                        "evaluate",
                                        "browser_stale_ref",
                                        "Browser element reference is stale. Take a new snapshot and try again.",
                                    );
                                    return;
                                }
                                if let Some(err_msg) = val.get("error").and_then(Value::as_str) {
                                    emit_cmd_err(
                                        &ctx,
                                        &req,
                                        "evaluate",
                                        "browser_unknown_error",
                                        err_msg,
                                    );
                                    return;
                                }
                                let result_json = val
                                    .get("resultJson")
                                    .and_then(Value::as_str)
                                    .unwrap_or("null")
                                    .to_owned();
                                let truncated = val
                                    .get("truncated")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                emit_cmd_ok(
                                    &ctx,
                                    &req,
                                    "evaluate",
                                    json!({
                                        "command": "evaluate",
                                        "browserId": bid,
                                        "resultJson": result_json,
                                        "truncated": truncated,
                                    }),
                                );
                            } else {
                                let result_json = serde_json::to_string(&val).unwrap_or_else(|_| "null".to_owned());
                                emit_cmd_ok(
                                    &ctx,
                                    &req,
                                    "evaluate",
                                    json!({
                                        "command": "evaluate",
                                        "browserId": bid,
                                        "result": val,
                                        "resultJson": result_json,
                                    }),
                                );
                            }
                        }
                        Err(msg) => {
                            emit_cmd_err(&ctx, &req, "evaluate", "browser_unknown_error", &msg);
                        }
                    });
                }
                "snapshot" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "snapshot",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    exec_script_json(&wv, SNAPSHOT_WITH_REFS_SCRIPT, move |res| match res {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("command".to_owned(), Value::String("snapshot".to_owned()));
                                if !bid.is_empty() {
                                    obj.insert("browserId".to_owned(), Value::String(bid));
                                }
                            }
                            emit_cmd_ok(&ctx, &req, "snapshot", val);
                        }
                        Err(msg) => {
                            emit_cmd_err(&ctx, &req, "snapshot", "browser_automation_failed", &msg);
                        }
                    });
                }
                "screenshot" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "screenshot",
                            "browser_tab_not_ready",
                            "WebView2 instance is not ready",
                        );
                        return;
                    };
                    let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                        emit_cmd_err(
                            &self.ctx,
                            request_id,
                            "screenshot",
                            "browser_unsupported",
                            "WebView2 CDP interface unavailable",
                        );
                        return;
                    };
                    let full_page = args
                        .get("fullPage")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let method = HSTRING::from("Page.captureScreenshot");
                    let params = if full_page {
                        r#"{"format":"png","captureBeyondViewport":true}"#
                    } else {
                        r#"{"format":"png"}"#
                    };
                    let params_w = HSTRING::from(params);
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                        move |res, json_out| {
                            if res.is_err() {
                                emit_cmd_err(
                                    &ctx,
                                    &req,
                                    "screenshot",
                                    "screenshot_failed",
                                    "Page.captureScreenshot failed",
                                );
                                return Ok(());
                            }
                            match decode_cdp_screenshot_result(&json_out, &bid) {
                                Ok(structured) => emit_cmd_ok(&ctx, &req, "screenshot", structured),
                                Err(msg) => {
                                    emit_cmd_err(&ctx, &req, "screenshot", "screenshot_failed", &msg)
                                }
                            }
                            Ok(())
                        },
                    ));
                    unsafe {
                        let _ = wv2.CallDevToolsProtocolMethod(
                            PCWSTR(method.as_ptr()),
                            PCWSTR(params_w.as_ptr()),
                            &handler,
                        );
                    }
                }
                "click" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "click", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("").to_owned();
                    let button = args.get("button").and_then(Value::as_str).unwrap_or("left").to_owned();
                    let double_click = args.get("doubleClick").and_then(Value::as_bool).unwrap_or(false);
                    let modifiers = parse_cdp_modifiers(args.get("modifiers"));
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    let locate_script = build_locate_ref_script(&ref_id);
                    let wv_c = wv.clone();
                    exec_script_json(&wv, &locate_script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "click",
                                "browser_stale_ref",
                                &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                            );
                        }
                        Ok(val) => {
                            let x = val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                            let y = val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                            let Ok(wv2) = wv_c.cast::<ICoreWebView2_2>() else {
                                emit_cmd_err(&ctx, &req, "click", "browser_unsupported", "WebView2 CDP interface unavailable");
                                return;
                            };
                            dispatch_cdp_click(wv2, ctx, req, bid, ref_id, x, y, button, double_click, modifiers);
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "click", "browser_automation_failed", &msg),
                    });
                }
                "hover" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "hover", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("").to_owned();
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    let locate_script = build_locate_ref_script(&ref_id);
                    let wv_h = wv.clone();
                    exec_script_json(&wv, &locate_script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "hover",
                                "browser_stale_ref",
                                &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                            );
                        }
                        Ok(val) => {
                            let x = val.get("x").and_then(Value::as_f64).unwrap_or(0.0);
                            let y = val.get("y").and_then(Value::as_f64).unwrap_or(0.0);
                            let Ok(wv2) = wv_h.cast::<ICoreWebView2_2>() else {
                                emit_cmd_err(&ctx, &req, "hover", "browser_unsupported", "WebView2 CDP interface unavailable");
                                return;
                            };
                            let params = json!({ "type": "mouseMoved", "x": x, "y": y }).to_string();
                            call_cdp_method(&wv2, "Input.dispatchMouseEvent", &params, move |cdp_res| {
                                if cdp_res.is_ok() {
                                    emit_cmd_ok(
                                        &ctx,
                                        &req,
                                        "hover",
                                        json!({ "command": "hover", "browserId": bid, "ref": ref_id, "x": x, "y": y }),
                                    );
                                } else {
                                    emit_cmd_err(&ctx, &req, "hover", "browser_automation_failed", "mouseMoved failed");
                                }
                            });
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "hover", "browser_automation_failed", &msg),
                    });
                }
                "fill" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "fill", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("").to_owned();
                    let value = args.get("value").and_then(Value::as_str).unwrap_or("");
                    let script = build_fill_ref_script(&ref_id, value);
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    exec_script_json(&wv, &script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "fill",
                                "browser_stale_ref",
                                &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                            );
                        }
                        Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_ok(&ctx, &req, "fill", json!({ "command": "fill", "browserId": bid, "ref": ref_id }));
                        }
                        Ok(val) => {
                            let msg = val.get("error").and_then(Value::as_str).unwrap_or("fill failed");
                            emit_cmd_err(&ctx, &req, "fill", "browser_automation_failed", msg);
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "fill", "browser_automation_failed", &msg),
                    });
                }
                "select" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "select", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let ref_id = args.get("ref").and_then(Value::as_str).unwrap_or("").to_owned();
                    let value = args.get("value").and_then(Value::as_str).unwrap_or("").to_owned();
                    let script = build_select_ref_script(&ref_id, &value);
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    exec_script_json(&wv, &script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "select",
                                "browser_stale_ref",
                                &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                            );
                        }
                        Ok(val) if val.get("ok").and_then(Value::as_bool) == Some(true) => {
                            emit_cmd_ok(
                                &ctx,
                                &req,
                                "select",
                                json!({ "command": "select", "browserId": bid, "ref": ref_id, "value": value }),
                            );
                        }
                        Ok(val) => {
                            let msg = val.get("error").and_then(Value::as_str).unwrap_or("select failed");
                            emit_cmd_err(&ctx, &req, "select", "browser_automation_failed", msg);
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "select", "browser_automation_failed", &msg),
                    });
                }
                "type" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "type", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                    let ref_opt = args.get("ref").and_then(Value::as_str).map(ToOwned::to_owned);
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();

                    let insert_fn = move |wv: ICoreWebView2, ref_for_result: Option<String>| {
                        let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                            emit_cmd_err(&ctx, &req, "type", "browser_unsupported", "WebView2 CDP interface unavailable");
                            return;
                        };
                        let params = json!({ "text": text }).to_string();
                        call_cdp_method(&wv2, "Input.insertText", &params, move |cdp_res| {
                            if cdp_res.is_ok() {
                                let mut out = json!({ "command": "type", "browserId": bid });
                                if let Some(r) = ref_for_result
                                    && let Some(obj) = out.as_object_mut()
                                {
                                    obj.insert("ref".to_owned(), Value::String(r));
                                }
                                emit_cmd_ok(&ctx, &req, "type", out);
                            } else {
                                emit_cmd_err(&ctx, &req, "type", "browser_automation_failed", "Input.insertText failed");
                            }
                        });
                    };

                    if let Some(ref_id) = ref_opt {
                        let focus_script = build_focus_ref_script(&ref_id);
                        let ctx_f = self.ctx.clone();
                        let req_f = request_id.to_owned();
                        let wv_f = wv.clone();
                        exec_script_json(&wv, &focus_script, move |res| match res {
                            Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                                emit_cmd_err(
                                    &ctx_f,
                                    &req_f,
                                    "type",
                                    "browser_stale_ref",
                                    &format!("Browser element reference {ref_id} is stale. Take a new snapshot and try again."),
                                );
                            }
                            Ok(_) => insert_fn(wv_f, Some(ref_id)),
                            Err(msg) => emit_cmd_err(&ctx_f, &req_f, "type", "browser_automation_failed", &msg),
                        });
                    } else {
                        insert_fn(wv, None);
                    }
                }
                "scroll" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "scroll", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let ref_opt = args.get("ref").and_then(Value::as_str).map(ToOwned::to_owned);
                    let mut delta_x = args.get("deltaX").and_then(Value::as_f64).unwrap_or(0.0);
                    let mut delta_y = args.get("deltaY").and_then(Value::as_f64).unwrap_or(0.0);
                    if delta_x == 0.0
                        && delta_y == 0.0
                        && let Some(dir) = args.get("direction").and_then(Value::as_str)
                    {
                        match dir {
                            "up" => delta_y = -400.0,
                            "down" => delta_y = 400.0,
                            "left" => delta_x = -400.0,
                            "right" => delta_x = 400.0,
                            _ => {}
                        }
                    }
                    let locate_script = if let Some(ref r) = ref_opt {
                        build_locate_ref_script(r)
                    } else {
                        "JSON.stringify({x:Math.max(1,(window.innerWidth||1)/2),y:Math.max(1,(window.innerHeight||1)/2)})".to_owned()
                    };
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    let wv_s = wv.clone();
                    exec_script_json(&wv, &locate_script, move |res| match res {
                        Ok(val) if val.get("staleRef").and_then(Value::as_bool) == Some(true) => {
                            let r_label = ref_opt.as_deref().unwrap_or("");
                            emit_cmd_err(
                                &ctx,
                                &req,
                                "scroll",
                                "browser_stale_ref",
                                &format!("Browser element reference {r_label} is stale. Take a new snapshot and try again."),
                            );
                        }
                        Ok(val) => {
                            let x = val.get("x").and_then(Value::as_f64).unwrap_or(1.0);
                            let y = val.get("y").and_then(Value::as_f64).unwrap_or(1.0);
                            let Ok(wv2) = wv_s.cast::<ICoreWebView2_2>() else {
                                emit_cmd_err(&ctx, &req, "scroll", "browser_unsupported", "WebView2 CDP interface unavailable");
                                return;
                            };
                            let params = json!({
                                "type": "mouseWheel",
                                "x": x,
                                "y": y,
                                "deltaX": delta_x,
                                "deltaY": delta_y
                            })
                            .to_string();
                            call_cdp_method(&wv2, "Input.dispatchMouseEvent", &params, move |cdp_res| {
                                if cdp_res.is_ok() {
                                    let mut out = json!({
                                        "command": "scroll",
                                        "browserId": bid,
                                        "deltaX": delta_x,
                                        "deltaY": delta_y,
                                        "x": x,
                                        "y": y
                                    });
                                    if let Some(r) = ref_opt
                                        && let Some(obj) = out.as_object_mut()
                                    {
                                        obj.insert("ref".to_owned(), Value::String(r));
                                    }
                                    emit_cmd_ok(&ctx, &req, "scroll", out);
                                } else {
                                    emit_cmd_err(&ctx, &req, "scroll", "browser_automation_failed", "mouseWheel failed");
                                }
                            });
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "scroll", "browser_automation_failed", &msg),
                    });
                }
                "wait" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "wait", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let text_cond = args.get("text").and_then(Value::as_str).map(ToOwned::to_owned);
                    let url_cond = args.get("url").and_then(Value::as_str).map(ToOwned::to_owned);
                    if text_cond.is_none() && url_cond.is_none() {
                        emit_cmd_err(&self.ctx, request_id, "wait", "invalid_browser_arguments", "wait requires 'text' or 'url'");
                        return;
                    }
                    let timeout_ms = args
                        .get("timeoutMs")
                        .and_then(Value::as_u64)
                        .unwrap_or(5_000)
                        .clamp(50, 30_000);
                    let Ok(wv2) = wv.cast::<ICoreWebView2_2>() else {
                        emit_cmd_err(&self.ctx, request_id, "wait", "browser_unsupported", "WebView2 CDP interface unavailable");
                        return;
                    };
                    let expr = build_wait_promise_script(text_cond.as_deref(), url_cond.as_deref(), timeout_ms);
                    let params = json!({
                        "expression": expr,
                        "awaitPromise": true,
                        "returnByValue": true
                    })
                    .to_string();
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    call_cdp_method(&wv2, "Runtime.evaluate", &params, move |cdp_res| match cdp_res {
                        Ok(raw) => {
                            let parsed = decode_execute_script_result(&raw).unwrap_or(Value::Null);
                            let val = parsed.pointer("/result/value").cloned().unwrap_or(Value::Null);
                            if val.get("ok").and_then(Value::as_bool) == Some(true) {
                                let matched = val.get("matched").and_then(Value::as_str).unwrap_or("text");
                                emit_cmd_ok(
                                    &ctx,
                                    &req,
                                    "wait",
                                    json!({ "command": "wait", "browserId": bid, "matched": matched }),
                                );
                            } else {
                                let msg = val
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("Timed out waiting for browser condition");
                                emit_cmd_err(&ctx, &req, "wait", "browser_timeout", msg);
                            }
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "wait", "browser_timeout", &msg),
                    });
                }
                "logs" => {
                    let Some(wv) = self.webview.borrow().as_ref().cloned() else {
                        emit_cmd_err(&self.ctx, request_id, "logs", "browser_tab_not_ready", "WebView2 instance is not ready");
                        return;
                    };
                    let max_entries = args
                        .get("maxEntries")
                        .or_else(|| args.get("limit"))
                        .and_then(Value::as_u64)
                        .unwrap_or(50)
                        .clamp(1, 200);
                    let level_filter = args.get("level").and_then(Value::as_str);
                    let script = build_logs_script(max_entries, level_filter);
                    let ctx = self.ctx.clone();
                    let req = request_id.to_owned();
                    let bid = browser_id.clone();
                    exec_script_json(&wv, &script, move |res| match res {
                        Ok(mut val) => {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("command".to_owned(), Value::String("logs".to_owned()));
                                if !bid.is_empty() {
                                    obj.insert("browserId".to_owned(), Value::String(bid));
                                }
                            }
                            emit_cmd_ok(&ctx, &req, "logs", val);
                        }
                        Err(msg) => emit_cmd_err(&ctx, &req, "logs", "browser_automation_failed", &msg),
                    });
                }
                _ => {
                    emit_cmd_err(
                        &self.ctx,
                        request_id,
                        name,
                        "unsupported_command",
                        &format!("Unsupported WebView command '{name}'"),
                    );
                }
            }
        }

        fn close(&self) {
            if self.closed.replace(true) {
                return;
            }
            self.generation.set(self.generation.get().wrapping_add(1));
            self.popups.borrow_mut().clear();
            *self.webview.borrow_mut() = None;
            if let Some(comp) = self.composition.borrow_mut().take() {
                unsafe {
                    let _ = comp.SetRootVisualTarget(None::<&windows::core::IUnknown>);
                }
            }
            if let Some(ctrl) = self.controller.borrow_mut().take() {
                unsafe {
                    let _ = ctrl.Close();
                }
            }
            *self.visual.borrow_mut() = None;
            *self.outer_visual.borrow_mut() = None;
            if self.host_hwnd_owned.replace(false) {
                let hwnd = self.host_hwnd.replace(HWND::default());
                if !hwnd.0.is_null() {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
        }
    }

    struct WindowsBrowserWebView {
        inner: Rc<BrowserInner>,
    }

    impl Drop for WindowsBrowserWebView {
        fn drop(&mut self) {
            self.inner.close();
        }
    }

    impl NativeComponent for WindowsBrowserWebView {
        fn composed(&self) -> bool {
            true
        }

        fn visual(&mut self, device: &IDCompositionDesktopDevice) -> Option<IDCompositionVisual2> {
            let outer = unsafe { device.CreateVisual() }.ok()?;
            let inner = unsafe { device.CreateVisual() }.ok()?;
            unsafe {
                outer.AddVisual(&inner, true, None).ok()?;
            }
            *self.inner.outer_visual.borrow_mut() = Some(outer.clone());
            *self.inner.visual.borrow_mut() = Some(inner);
            self.inner.apply_placement(self.inner.last_placement.get());
            self.inner.maybe_start();
            Some(outer)
        }

        fn placed(&mut self, at: Option<Placement>) {
            self.inner.apply_placement(at);
        }

        fn set_prop(&mut self, name: &str, value: Option<&Value>) {
            match name {
                "profileId" => {
                    let next = value
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("default")
                        .to_owned();
                    *self.inner.profile_id.borrow_mut() = next;
                }
                "partitionDir" => {
                    let next = value.and_then(Value::as_str).map(ToOwned::to_owned);
                    let changed = *self.inner.partition_dir.borrow() != next;
                    *self.inner.partition_dir.borrow_mut() = next;
                    if changed && self.inner.started.get() {
                        self.inner.reset_controller_for_switch();
                    }
                    self.inner.maybe_start();
                }
                "proxyPort" => {
                    let port = value
                        .and_then(Value::as_u64)
                        .and_then(|p| u16::try_from(p).ok())
                        .filter(|p| *p > 0);
                    let changed = self.inner.proxy_port.get() != port;
                    self.inner.proxy_port.set(port);
                    if changed && self.inner.started.get() {
                        self.inner.reset_controller_for_switch();
                        self.inner.maybe_start();
                    }
                }
                "url" => {
                    if let Some(url) = value.and_then(Value::as_str) {
                        self.inner.navigate(url);
                    }
                }
                _ => {}
            }
        }

        fn command(&mut self, name: &str, args: &Value) {
            self.inner.handle_command(name, args);
        }
    }

    pub fn register(components: &Components) {
        components.register(
            BROWSER_WEBVIEW_COMPONENT_NAME,
            Rc::new(|ctx| {
                Box::new(WindowsBrowserWebView {
                    inner: Rc::new(BrowserInner {
                        ctx,
                        profile_id: RefCell::new("default".to_owned()),
                        partition_dir: RefCell::new(None),
                        proxy_port: Cell::new(None),
                        pending_url: RefCell::new(None),
                        last_url: RefCell::new(None),
                        last_placement: Cell::new(None),
                        host_hwnd: Cell::new(HWND::default()),
                        host_hwnd_owned: Cell::new(false),
                        generation: Cell::new(0),
                        started: Cell::new(false),
                        closed: Cell::new(false),
                        env: RefCell::new(None),
                        outer_visual: RefCell::new(None),
                        visual: RefCell::new(None),
                        composition: RefCell::new(None),
                        controller: RefCell::new(None),
                        webview: RefCell::new(None),
                        popups: RefCell::new(Vec::new()),
                    }),
                })
            }),
        );
    }

    const CONSOLE_CAPTURE_INIT_SCRIPT: &str = r#"(function(){
  if (window.__lyrelConsoleHooked) return;
  window.__lyrelConsoleHooked = true;
  window.__lyrelConsoleLogs = [];
  ['log','info','warn','error','debug'].forEach(function(level){
    var orig = console[level];
    console[level] = function(){
      try {
        var args = Array.prototype.slice.call(arguments).map(function(a){
          if (typeof a === 'string') return a;
          try { return JSON.stringify(a); } catch(_) { return String(a); }
        });
        window.__lyrelConsoleLogs.push({ level: level, text: args.join(' '), timestamp: Date.now() });
        if (window.__lyrelConsoleLogs.length > 200) window.__lyrelConsoleLogs.shift();
      } catch(_) {}
      return orig && orig.apply(console, arguments);
    };
  });
})();"#;

    const SNAPSHOT_WITH_REFS_SCRIPT: &str = r#"(function(){
  var MAX_REFS = 500;
  var refs = {};
  var lines = [];
  var refIdx = 0;
  var nodeCount = 0;
  function norm(s){ return String(s||'').replace(/[\u200b\u00ad]/g,'').replace(/[\r\n\s\t]+/g,' ').trim(); }
  function roleFor(el){
    var r = (el.getAttribute && el.getAttribute('role')) || '';
    if (r && r !== 'presentation' && r !== 'none') return r.split(/\s+/)[0].toLowerCase();
    var tag = el.tagName ? el.tagName.toLowerCase() : '';
    if (/^h[1-6]$/.test(tag)) return 'heading';
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'select') return 'combobox';
    if (tag === 'textarea') return 'textbox';
    if (el.isContentEditable) return 'textbox';
    if (tag === 'input') {
      var t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'button' || t === 'submit' || t === 'reset') return 'button';
      if (t === 'search') return 'searchbox';
      if (t === 'hidden') return null;
      return 'textbox';
    }
    return null;
  }
  function nameFor(el){
    var label = '';
    if (el.id) {
      try {
        var lbl = document.querySelector('label[for="' + CSS.escape(el.id) + '"]');
        if (lbl) label = norm(lbl.textContent);
      } catch(_) {}
    }
    if (!label && el.closest) {
      var cl = el.closest('label');
      if (cl) label = norm(cl.textContent);
    }
    return norm(
      (el.getAttribute && el.getAttribute('aria-label')) ||
      label ||
      (el.getAttribute && el.getAttribute('placeholder')) ||
      (el.getAttribute && el.getAttribute('title')) ||
      el.textContent ||
      el.value ||
      ''
    ).slice(0, 120);
  }
  function visible(el){
    if (!el || el.nodeType !== 1) return false;
    var cs = window.getComputedStyle(el);
    if (!cs || cs.display === 'none' || cs.visibility === 'hidden' || Number(cs.opacity) === 0) return false;
    var rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }
  var all = document.querySelectorAll('a[href],button,input,select,textarea,h1,h2,h3,h4,h5,h6,[role],[contenteditable="true"]');
  for (var i = 0; i < all.length && refIdx < MAX_REFS; i++) {
    var el = all[i];
    if (!visible(el)) continue;
    var role = roleFor(el);
    if (!role) continue;
    nodeCount++;
    var name = nameFor(el);
    var ref = null;
    if (role !== 'heading') {
      refIdx++;
      ref = '@e' + refIdx;
      refs[ref] = el;
    }
    var line = '- ' + role + (name ? ' ' + JSON.stringify(name) : '') + (ref ? ' [ref=' + ref + ']' : '');
    lines.push(line);
  }
  window.__lyrelSnapshotRefs = refs;
  var snap = lines.join('\n').slice(0, 80000);
  var bodyText = (document.body && document.body.innerText || '').slice(0, 8192);
  return JSON.stringify({
    url: location.href,
    title: document.title || '',
    text: bodyText,
    format: 'aria-yaml',
    snapshot: snap,
    truncated: refIdx >= MAX_REFS,
    stats: {
      nodeCount: nodeCount,
      refCount: refIdx,
      textLength: snap.length
    }
  });
})()"#;

    fn read_history_flags(wv: &ICoreWebView2) -> (bool, bool) {
        let mut can_back = BOOL::default();
        let mut can_fwd = BOOL::default();
        unsafe {
            let _ = wv.CanGoBack(&mut can_back);
            let _ = wv.CanGoForward(&mut can_fwd);
        }
        (can_back.as_bool(), can_fwd.as_bool())
    }

    fn read_source_url(wv: &ICoreWebView2) -> String {
        let mut ptr = PWSTR::null();
        unsafe { wv.Source(&mut ptr).map(|()| take_pwstr(ptr)) }.unwrap_or_default()
    }

    fn emit_cmd_ok(ctx: &ComponentContext, request_id: &str, command: &str, result: Value) {
        ctx.emit(
            "commandResult",
            json!({
                "requestId": request_id,
                "command": command,
                "ok": true,
                "result": result,
            }),
        );
    }

    fn emit_cmd_err(
        ctx: &ComponentContext,
        request_id: &str,
        command: &str,
        code: &str,
        message: &str,
    ) {
        ctx.emit(
            "commandResult",
            json!({
                "requestId": request_id,
                "command": command,
                "ok": false,
                "error": {
                    "code": code,
                    "message": message,
                }
            }),
        );
    }

    fn parse_cdp_modifiers(val: Option<&Value>) -> u32 {
        match val {
            Some(Value::Number(n)) => n.as_u64().and_then(|u| u32::try_from(u).ok()).unwrap_or(0),
            Some(Value::Array(arr)) => {
                let mut mask = 0u32;
                for item in arr {
                    if let Some(s) = item.as_str() {
                        match s {
                            "Alt" => mask |= 1,
                            "Control" => mask |= 2,
                            "Meta" => mask |= 4,
                            "Shift" => mask |= 8,
                            _ => {}
                        }
                    }
                }
                mask
            }
            _ => 0,
        }
    }

    fn exec_script_json(
        wv: &ICoreWebView2,
        script: &str,
        cb: impl FnOnce(Result<Value, String>) + 'static,
    ) {
        let script_w = HSTRING::from(script);
        let handler = ExecuteScriptCompletedHandler::create(Box::new(move |res, out| {
            if let Err(err) = res {
                cb(Err(format!("ExecuteScript failed: {err}")));
                return Ok(());
            }
            cb(decode_execute_script_result(&out));
            Ok(())
        }));
        if let Err(err) = unsafe { wv.ExecuteScript(PCWSTR(script_w.as_ptr()), &handler) } {
            let _ = err;
        }
    }

    fn call_cdp_method(
        wv2: &ICoreWebView2_2,
        method_name: &str,
        params_json: &str,
        cb: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let method_w = HSTRING::from(method_name);
        let params_w = HSTRING::from(params_json);
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
            move |res, out| {
                match res {
                    Ok(()) => cb(Ok(out)),
                    Err(err) => cb(Err(format!("CDP {err}"))),
                }
                Ok(())
            },
        ));
        if let Err(err) = unsafe {
            wv2.CallDevToolsProtocolMethod(
                PCWSTR(method_w.as_ptr()),
                PCWSTR(params_w.as_ptr()),
                &handler,
            )
        } {
            let _ = err;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_cdp_click(
        wv2: ICoreWebView2_2,
        ctx: ComponentContext,
        req: String,
        bid: String,
        ref_id: String,
        x: f64,
        y: f64,
        button: String,
        double_click: bool,
        modifiers: u32,
    ) {
        let move_params = json!({
            "type": "mouseMoved",
            "x": x,
            "y": y,
            "modifiers": modifiers,
        })
        .to_string();
        let click_count = if double_click { 2 } else { 1 };
        let wv2_p = wv2.clone();
        call_cdp_method(&wv2, "Input.dispatchMouseEvent", &move_params, move |res| {
            if let Err(msg) = res {
                emit_cmd_err(&ctx, &req, "click", "browser_automation_failed", &msg);
                return;
            }
            let press_params = json!({
                "type": "mousePressed",
                "x": x,
                "y": y,
                "button": button,
                "clickCount": click_count,
                "modifiers": modifiers,
            })
            .to_string();
            let wv2_r = wv2_p.clone();
            let ctx_r = ctx.clone();
            let req_r = req.clone();
            let bid_r = bid.clone();
            let ref_r = ref_id.clone();
            let button_r = button.clone();
            call_cdp_method(&wv2_p, "Input.dispatchMouseEvent", &press_params, move |res2| {
                if let Err(msg) = res2 {
                    emit_cmd_err(&ctx_r, &req_r, "click", "browser_automation_failed", &msg);
                    return;
                }
                let release_params = json!({
                    "type": "mouseReleased",
                    "x": x,
                    "y": y,
                    "button": button_r,
                    "clickCount": click_count,
                    "modifiers": modifiers,
                })
                .to_string();
                call_cdp_method(&wv2_r, "Input.dispatchMouseEvent", &release_params, move |res3| {
                    if let Err(msg) = res3 {
                        emit_cmd_err(&ctx_r, &req_r, "click", "browser_automation_failed", &msg);
                    } else {
                        emit_cmd_ok(
                            &ctx_r,
                            &req_r,
                            "click",
                            json!({
                                "command": "click",
                                "browserId": bid_r,
                                "ref": ref_r,
                                "x": x,
                                "y": y,
                            }),
                        );
                    }
                });
            });
        });
    }

    fn build_locate_ref_script(ref_id: &str) -> String {
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (el.scrollIntoView) el.scrollIntoView({{ block: 'center', inline: 'center' }});
  var rect = el.getBoundingClientRect();
  return JSON.stringify({{ x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 }});
}})()"#
        )
    }

    fn build_focus_ref_script(ref_id: &str) -> String {
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (el.scrollIntoView) el.scrollIntoView({{ block: 'center', inline: 'center' }});
  if (el.focus) el.focus({{ preventScroll: true }});
  return JSON.stringify({{ focused: true }});
}})()"#
        )
    }

    fn build_fill_ref_script(ref_id: &str, value: &str) -> String {
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
        let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  var val = {val_json};
  if (el.focus) el.focus({{ preventScroll: true }});
  var tag = el.tagName ? el.tagName.toLowerCase() : '';
  if (tag === 'input' || tag === 'textarea') {{
    var proto = tag === 'textarea' ? window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype : window.HTMLInputElement && window.HTMLInputElement.prototype;
    var desc = proto && Object.getOwnPropertyDescriptor(proto, 'value');
    if (desc && desc.set) desc.set.call(el, val); else el.value = val;
  }} else if (el.isContentEditable) {{
    el.textContent = val;
  }} else {{
    return JSON.stringify({{ ok: false, error: 'Element is not editable' }});
  }}
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
        )
    }

    fn build_select_ref_script(ref_id: &str, value: &str) -> String {
        let ref_json = serde_json::to_string(ref_id).unwrap_or_else(|_| "\"\"".to_owned());
        let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
        format!(
            r#"(function(){{
  var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{ref_json}];
  if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }});
  if (!el.tagName || el.tagName.toLowerCase() !== 'select') return JSON.stringify({{ ok: false, error: 'Element is not a <select>' }});
  var val = {val_json};
  var matched = false;
  for (var i = 0; i < el.options.length; i++) {{
    var opt = el.options[i];
    if (opt.value === val || opt.text === val) {{
      el.value = opt.value;
      matched = true;
      break;
    }}
  }}
  if (!matched) el.value = val;
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return JSON.stringify({{ ok: true }});
}})()"#
        )
    }

    fn build_evaluate_function_script(function_source: &str, ref_opt: Option<&str>) -> String {
        let ref_expr = match ref_opt {
            Some(r) => {
                let r_json = serde_json::to_string(r).unwrap_or_else(|_| "\"\"".to_owned());
                format!(
                    "var el = window.__lyrelSnapshotRefs && window.__lyrelSnapshotRefs[{r_json}]; if (!el || !el.isConnected) return JSON.stringify({{ staleRef: true }}); args.push(el);"
                )
            }
            None => String::new(),
        };
        format!(
            r#"(async function(readFn){{
  try {{
    var fn = readFn();
    if (typeof fn !== 'function') return JSON.stringify({{ error: 'browser_evaluate function must evaluate to a function.' }});
    var args = [];
    {ref_expr}
    var value = await fn.apply(null, args);
    var jsonStr = JSON.stringify(value);
    if (jsonStr === undefined) jsonStr = 'null';
    if (jsonStr.length <= 80000) return JSON.stringify({{ ok: true, resultJson: jsonStr, truncated: false }});
    return JSON.stringify({{ ok: true, resultJson: JSON.stringify(jsonStr.slice(0, 79000)), truncated: true }});
  }} catch (e) {{
    return JSON.stringify({{ error: e && e.message ? e.message : String(e) }});
  }}
}})(function(){{ return ({function_source}); }})"#
        )
    }

    fn build_wait_promise_script(
        text_cond: Option<&str>,
        url_cond: Option<&str>,
        timeout_ms: u64,
    ) -> String {
        let text_json = text_cond
            .and_then(|t| serde_json::to_string(t).ok())
            .unwrap_or_else(|| "null".to_owned());
        let url_json = url_cond
            .and_then(|u| serde_json::to_string(u).ok())
            .unwrap_or_else(|| "null".to_owned());
        format!(
            r#"new Promise(function(resolve){{
  var targetText = {text_json};
  var targetUrl = {url_json};
  var deadline = Date.now() + {timeout_ms};
  function check(){{
    if (targetUrl !== null && String(location.href || '').indexOf(targetUrl) !== -1) {{
      resolve({{ ok: true, matched: 'url' }});
      return true;
    }}
    if (targetText !== null && String((document.body && document.body.innerText) || '').indexOf(targetText) !== -1) {{
      resolve({{ ok: true, matched: 'text' }});
      return true;
    }}
    return false;
  }}
  if (check()) return;
  var timer = setInterval(function(){{
    if (check()) {{ clearInterval(timer); return; }}
    if (Date.now() >= deadline) {{
      clearInterval(timer);
      resolve({{ ok: false, message: 'Timed out waiting for browser condition' }});
    }}
  }}, 50);
}})"#
        )
    }

    fn build_logs_script(max_entries: u64, level_filter: Option<&str>) -> String {
        let level_json = level_filter
            .and_then(|l| serde_json::to_string(l).ok())
            .unwrap_or_else(|| "null".to_owned());
        format!(
            r#"(function(){{
  var level = {level_json};
  var maxN = {max_entries};
  var rawConsole = Array.isArray(window.__lyrelConsoleLogs) ? window.__lyrelConsoleLogs : [];
  if (level) rawConsole = rawConsole.filter(function(e){{ return e && e.level === level; }});
  var net = [];
  try {{
    var entries = performance.getEntriesByType('resource').concat(performance.getEntriesByType('navigation'));
    net = entries.slice(-maxN).map(function(e){{
      return {{
        url: e.name,
        method: e.initiatorType === 'navigation' ? 'GET' : undefined,
        type: e.initiatorType,
        status: typeof e.responseStatus === 'number' && e.responseStatus > 0 ? e.responseStatus : undefined,
        startTime: e.startTime,
        duration: e.duration,
        transferSize: typeof e.transferSize === 'number' ? e.transferSize : undefined
      }};
    }});
  }} catch(_) {{}}
  return JSON.stringify({{
    console: rawConsole.slice(-maxN),
    network: net
  }});
}})()"#
        )
    }
}

/// Deferred macOS `WKWebView` implementation boundary.
///
/// Deferred to macOS host verification.
///
/// Planned native APIs:
/// - Per-`(route, profile)` isolation via `WKWebsiteDataStore(forIdentifier:)`.
/// - Remote host SOCKS5 proxy via `WKWebViewConfiguration.proxyConfigurations` (`NWProxyConfig`).
/// - Controlled child popup via `WKUIDelegate.webView(_:createWebViewWith:for:windowFeatures:)`.
/// - Guest-first keyboard isolation in `WKWebView` subclass `performKeyEquivalent(with:)`.
#[cfg(target_os = "macos")]
pub mod macos_contract {}

/// Deferred Linux `WebKitGTK` implementation boundary.
///
/// Deferred to Linux host verification.
///
/// Planned native APIs:
/// - Per-`(route, profile)` isolation via `WebKitNetworkSession::new(data_dir, cache_dir)`.
/// - Remote host SOCKS5 proxy via `WebKitNetworkProxySettings` (`socks5://127.0.0.1:<port>`).
/// - Controlled child popup via `WebKitWebView::create` signal.
/// - Guest-first keyboard isolation via GTK key event controller (capture phase).
#[cfg(target_os = "linux")]
pub mod linux_contract {}
