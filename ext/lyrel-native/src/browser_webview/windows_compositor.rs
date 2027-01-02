//! Windows WebView2 DirectComposition visual tree synthesis and environment cache.

#![cfg(target_os = "windows")]

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use nsh_platform_windows::{ComponentContext, Components, NativeComponent, Placement};
use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2CompositionController, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2Environment3, ICoreWebView2EnvironmentOptions,
};
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoreWebView2EnvironmentOptions,
    CreateCoreWebView2CompositionControllerCompletedHandler,
    CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionDesktopDevice, IDCompositionVisual2,
};
use windows::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE};
use windows::core::{HRESULT, HSTRING, Interface, PCWSTR};

use super::BROWSER_WEBVIEW_COMPONENT_NAME;
use super::automation_driver::CONSOLE_CAPTURE_INIT_SCRIPT;
use super::popup_policy::{POPUP_CLASS_NAME, PopupEntry, ensure_popup_class_registered};
use crate::browser_rpc::is_allowed_navigation_scheme;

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

pub(super) struct BrowserInner {
    pub(super) ctx: ComponentContext,
    pub(super) profile_id: RefCell<String>,
    pub(super) partition_dir: RefCell<Option<String>>,
    pub(super) proxy_port: Cell<Option<u16>>,
    pub(super) pending_url: RefCell<Option<String>>,
    pub(super) last_url: RefCell<Option<String>>,
    pub(super) last_placement: Cell<Option<Placement>>,
    pub(super) host_hwnd: Cell<HWND>,
    pub(super) host_hwnd_owned: Cell<bool>,
    pub(super) generation: Cell<u64>,
    pub(super) started: Cell<bool>,
    pub(super) closed: Cell<bool>,
    pub(super) env: RefCell<Option<ICoreWebView2Environment>>,
    pub(super) outer_visual: RefCell<Option<IDCompositionVisual2>>,
    pub(super) visual: RefCell<Option<IDCompositionVisual2>>,
    pub(super) composition: RefCell<Option<ICoreWebView2CompositionController>>,
    pub(super) controller: RefCell<Option<ICoreWebView2Controller>>,
    pub(super) webview: RefCell<Option<ICoreWebView2>>,
    pub(super) popups: RefCell<Vec<Rc<RefCell<PopupEntry>>>>,
}

impl BrowserInner {
    pub(super) fn apply_placement(&self, placement: Option<Placement>) {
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
        let handler = CreateCoreWebView2CompositionControllerCompletedHandler::create(Box::new(
            move |res, comp| {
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
            },
        ));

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
            AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| Ok(())));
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

    pub(super) fn navigate(&self, url: &str) {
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
