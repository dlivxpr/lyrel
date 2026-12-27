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
        ICoreWebView2, ICoreWebView2_2, ICoreWebView2_13, ICoreWebView2CompositionController,
        ICoreWebView2Controller, ICoreWebView2Environment, ICoreWebView2Environment3,
        ICoreWebView2EnvironmentOptions, ICoreWebView2NewWindowRequestedEventArgs2,
        ICoreWebView2Profile2,
    };
    use webview2_com::{
        AcceleratorKeyPressedEventHandler, CallDevToolsProtocolMethodCompletedHandler,
        ClearBrowsingDataCompletedHandler, CoreWebView2EnvironmentOptions,
        CreateCoreWebView2CompositionControllerCompletedHandler,
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
        NavigationCompletedEventHandler, NavigationStartingEventHandler,
        NewWindowRequestedEventHandler, take_pwstr,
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
        classify_key_event, classify_new_window, is_allowed_navigation_scheme,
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
            let nav_start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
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
                }
                Ok(())
            }));

            let weak_done = Rc::downgrade(self);
            let nav_done = NavigationCompletedEventHandler::create(Box::new(move |wv, args| {
                let Some(inner) = weak_done.upgrade() else {
                    return Ok(());
                };
                let mut ok = BOOL::default();
                if let Some(args) = args {
                    let _ = unsafe { args.IsSuccess(&mut ok) };
                }
                let url = wv
                    .and_then(|w| {
                        let mut ptr = PWSTR::null();
                        unsafe { w.Source(&mut ptr).map(|()| take_pwstr(ptr)) }.ok()
                    })
                    .unwrap_or_default();
                inner.ctx.emit(
                    "navigationStateChange",
                    json!({
                        "url": url,
                        "ok": ok.as_bool(),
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
            match name {
                "navigate" => {
                    if let Some(url) = args.get("url").and_then(Value::as_str) {
                        self.navigate(url);
                    }
                }
                "back" => {
                    if let Some(wv) = self.webview.borrow().as_ref() {
                        unsafe {
                            let _ = wv.GoBack();
                        }
                    }
                }
                "forward" => {
                    if let Some(wv) = self.webview.borrow().as_ref() {
                        unsafe {
                            let _ = wv.GoForward();
                        }
                    }
                }
                "reload" => {
                    if let Some(wv) = self.webview.borrow().as_ref() {
                        unsafe {
                            let _ = wv.Reload();
                        }
                    }
                }
                "clearProfileData" => {
                    if let Some(wv) = self.webview.borrow().as_ref()
                        && let Ok(wv13) = wv.cast::<ICoreWebView2_13>()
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
                    }
                }
                "keypress" => {
                    // Strictly scoped to this target WebView via CDP; marked source="agent".
                    let key = args.get("key").and_then(Value::as_str).unwrap_or("");
                    let modifiers = args
                        .get("modifiers")
                        .and_then(|v| {
                            v.as_u64()
                                .or_else(|| v.as_i64().and_then(|n| u64::try_from(n).ok()))
                        })
                        .and_then(|n| u32::try_from(n).ok())
                        .unwrap_or(0);
                    if let Some(wv) = self.webview.borrow().as_ref()
                        && let Ok(wv2) = wv.cast::<ICoreWebView2_2>()
                    {
                        let down_params = json!({
                            "type": "keyDown",
                            "key": key,
                            "modifiers": modifiers,
                        })
                        .to_string();
                        let up_params = json!({
                            "type": "keyUp",
                            "key": key,
                            "modifiers": modifiers,
                        })
                        .to_string();
                        let method = HSTRING::from("Input.dispatchKeyEvent");
                        let down_w = HSTRING::from(down_params);
                        let ctx = self.ctx.clone();
                        let req = request_id.to_owned();
                        let wv2_up = wv2.clone();
                        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                            move |res, _| {
                                if res.is_err() {
                                    ctx.emit(
                                        "commandResult",
                                        json!({
                                            "requestId": req,
                                            "command": "keypress",
                                            "source": KeyEventSource::Agent.as_str(),
                                            "ok": false
                                        }),
                                    );
                                    return Ok(());
                                }
                                let up_method = HSTRING::from("Input.dispatchKeyEvent");
                                let up_w = HSTRING::from(up_params.as_str());
                                let ctx_up = ctx.clone();
                                let req_up = req.clone();
                                let up_handler = CallDevToolsProtocolMethodCompletedHandler::create(
                                    Box::new(move |up_res, _| {
                                        ctx_up.emit(
                                            "commandResult",
                                            json!({
                                                "requestId": req_up,
                                                "command": "keypress",
                                                "source": KeyEventSource::Agent.as_str(),
                                                "ok": up_res.is_ok()
                                            }),
                                        );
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
                    }
                }
                "evaluate" => {
                    let script = args.get("script").and_then(Value::as_str).unwrap_or("");
                    if let Some(wv) = self.webview.borrow().as_ref() {
                        let script_w = HSTRING::from(script);
                        let ctx = self.ctx.clone();
                        let req = request_id.to_owned();
                        let handler =
                            ExecuteScriptCompletedHandler::create(Box::new(move |res, out| {
                                ctx.emit(
                                    "commandResult",
                                    json!({
                                        "requestId": req,
                                        "command": "evaluate",
                                        "ok": res.is_ok(),
                                        "result": out
                                    }),
                                );
                                Ok(())
                            }));
                        unsafe {
                            let _ = wv.ExecuteScript(PCWSTR(script_w.as_ptr()), &handler);
                        }
                    }
                }
                "snapshot" => {
                    if let Some(wv) = self.webview.borrow().as_ref() {
                        let script = "(function(){return JSON.stringify({url:location.href,title:document.title,text:(document.body&&document.body.innerText||'').slice(0,8192)});})()";
                        let script_w = HSTRING::from(script);
                        let ctx = self.ctx.clone();
                        let req = request_id.to_owned();
                        let handler =
                            ExecuteScriptCompletedHandler::create(Box::new(move |res, out| {
                                ctx.emit(
                                    "commandResult",
                                    json!({
                                        "requestId": req,
                                        "command": "snapshot",
                                        "ok": res.is_ok(),
                                        "result": out
                                    }),
                                );
                                Ok(())
                            }));
                        unsafe {
                            let _ = wv.ExecuteScript(PCWSTR(script_w.as_ptr()), &handler);
                        }
                    }
                }
                "screenshot" => {
                    if let Some(wv) = self.webview.borrow().as_ref()
                        && let Ok(wv2) = wv.cast::<ICoreWebView2_2>()
                    {
                        let method = HSTRING::from("Page.captureScreenshot");
                        let params_w = HSTRING::from(r#"{"format":"png"}"#);
                        let ctx = self.ctx.clone();
                        let req = request_id.to_owned();
                        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(
                            move |res, json_out| {
                                ctx.emit(
                                    "commandResult",
                                    json!({
                                        "requestId": req,
                                        "command": "screenshot",
                                        "ok": res.is_ok(),
                                        "result": json_out
                                    }),
                                );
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
                }
                _ => {
                    self.ctx.emit(
                        "commandResult",
                        json!({
                            "requestId": request_id,
                            "command": name,
                            "ok": false,
                            "error": { "code": "unsupported_command", "message": format!("Unsupported WebView command '{name}'") }
                        }),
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
}

/// Deferred macOS `WKWebView` implementation boundary.
#[cfg(target_os = "macos")]
pub mod macos_contract {
    //! Deferred to macOS host verification.
    //!
    //! Planned native APIs:
    //! - Per-`(route, profile)` isolation via `WKWebsiteDataStore(forIdentifier:)`.
    //! - Remote host SOCKS5 proxy via `WKWebViewConfiguration.proxyConfigurations` (`NWProxyConfig`).
    //! - Controlled child popup via `WKUIDelegate.webView(_:createWebViewWith:for:windowFeatures:)`.
    //! - Guest-first keyboard isolation in `WKWebView` subclass `performKeyEquivalent(with:)`.
}

/// Deferred Linux `WebKitGTK` implementation boundary.
#[cfg(target_os = "linux")]
pub mod linux_contract {
    //! Deferred to Linux host verification.
    //!
    //! Planned native APIs:
    //! - Per-`(route, profile)` isolation via `WebKitNetworkSession::new(data_dir, cache_dir)`.
    //! - Remote host SOCKS5 proxy via `WebKitNetworkProxySettings` (`socks5://127.0.0.1:<port>`).
    //! - Controlled child popup via `WebKitWebView::create` signal.
    //! - Guest-first keyboard isolation via GTK key event controller (capture phase).
}
