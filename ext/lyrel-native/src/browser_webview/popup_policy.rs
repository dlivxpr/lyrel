//! Controlled OAuth/payment child popup policy, navigation guards, and keyboard isolation.

#![cfg(target_os = "windows")]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::json;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN, COREWEBVIEW2_PHYSICAL_KEY_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Environment, ICoreWebView2NewWindowRequestedEventArgs2,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CreateCoreWebView2ControllerCompletedHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW,
    SW_SHOW, ShowWindow, WINDOW_EX_STYLE, WM_DESTROY, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, PWSTR};

use super::automation_driver::{read_history_flags, read_source_url};
use super::windows_compositor::BrowserInner;
use crate::browser_rpc::{
    GuestKeyAction, GuestKeyEvent, KeyEventSource, NewWindowContext, NewWindowDecision,
    classify_key_event, classify_new_window, describe_web_error_status,
    is_allowed_navigation_scheme,
};

const VK_L: u32 = 0x4C;
const VK_R: u32 = 0x52;
const VK_T: u32 = 0x54;
pub(super) const POPUP_CLASS_NAME: &str = "LyrelBrowserOAuthPopup";

thread_local! {
    static POPUP_CLASS_REGISTERED: Cell<bool> = const { Cell::new(false) };
}

pub(super) struct PopupEntry {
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

pub(super) fn ensure_popup_class_registered() {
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

impl BrowserInner {
    pub(super) fn wire_navigation_and_popup(self: &Rc<Self>, webview: &ICoreWebView2) {
        let mut token = 0i64;

        let weak_nav = Rc::downgrade(self);
        let nav_start = NavigationStartingEventHandler::create(Box::new(move |wv, args| {
            let (Some(inner), Some(args)) = (weak_nav.upgrade(), args) else {
                return Ok(());
            };
            let mut uri_ptr = PWSTR::null();
            let uri =
                unsafe { args.Uri(&mut uri_ptr).map(|()| take_pwstr(uri_ptr)) }.unwrap_or_default();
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
                let (can_back, can_fwd) = wv.as_ref().map_or((false, false), read_history_flags);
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
            let uri =
                unsafe { args.Uri(&mut uri_ptr).map(|()| take_pwstr(uri_ptr)) }.unwrap_or_default();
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

    pub(super) fn wire_keyboard_isolation(self: &Rc<Self>, controller: &ICoreWebView2Controller) {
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
                COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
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
}
