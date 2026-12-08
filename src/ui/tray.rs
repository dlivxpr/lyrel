//! Desktop System Tray coordination state & native OS tray icon/menu for Lyrel Next.
//!
//! Tracks tray residency (`show_tray_icon`), unread badge count, tooltip text,
//! and tray menu commands (`Show`, `NewWindow`, `ToggleCaffeine`, `OpenSettings`,
//! `Quit`) with a real Win32 `Shell_NotifyIconW` native tray backend on Windows
//! (so closing the last window retires cleanly to the OS tray and never strands
//! an unreachable background process).

use gpui_kit::{App, BorrowAppContext as _, Global};

#[cfg(all(target_os = "windows", not(test)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction {
    Show,
    NewWindow,
    ToggleCaffeine,
    OpenSettings,
    Quit,
}

/// Process-wide System Tray state installed as a GPUI Global.
#[derive(Clone, Debug)]
pub(crate) struct TrayState {
    enabled: bool,
    native_ready: bool,
    tooltip: String,
    unread_count: usize,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            enabled: false,
            native_ready: false,
            tooltip: format!("Lyrel v{}", env!("CARGO_PKG_VERSION")),
            unread_count: 0,
        }
    }
}

impl Global for TrayState {}

impl TrayState {
    pub(crate) fn init(cx: &mut App, enabled: bool) {
        if !cx.has_global::<Self>() {
            let mut state = Self {
                enabled,
                ..Self::default()
            };
            #[cfg(all(target_os = "windows", not(test)))]
            {
                let rx = win_native::ensure_started();
                state.native_ready = win_native::sync(enabled, &state.tooltip);
                if let Some(rx) = rx {
                    cx.spawn(async move |cx| {
                        while let Ok(action) = rx.recv().await {
                            cx.update(|cx| Self::dispatch(action, cx));
                        }
                    })
                    .detach();
                }
            }
            #[cfg(any(not(target_os = "windows"), test))]
            {
                state.native_ready = enabled;
            }
            cx.set_global(state);
        } else {
            cx.update_global::<Self, _>(|tray, _| tray.set_enabled(enabled));
        }
    }

    #[cfg(test)]
    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// True only when tray residency is enabled AND the native tray icon is live
    /// (preventing headless process stranding if native icon creation failed).
    pub(crate) fn can_retire_to_tray(&self) -> bool {
        self.enabled && self.native_ready
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        #[cfg(all(target_os = "windows", not(test)))]
        {
            self.native_ready = win_native::sync(enabled, &self.tooltip);
        }
        #[cfg(any(not(target_os = "windows"), test))]
        {
            self.native_ready = enabled;
        }
    }

    pub(crate) fn set_unread_count(&mut self, count: usize) {
        if self.unread_count == count {
            return;
        }
        self.unread_count = count;
        self.tooltip = if count == 0 {
            format!("Lyrel v{}", env!("CARGO_PKG_VERSION"))
        } else {
            format!("Lyrel · {count} unread")
        };
        #[cfg(all(target_os = "windows", not(test)))]
        if self.enabled {
            self.native_ready = win_native::sync(true, &self.tooltip);
        }
    }

    pub(crate) fn shutdown(&mut self) {
        #[cfg(all(target_os = "windows", not(test)))]
        {
            let _ = win_native::sync(false, "");
        }
        self.native_ready = false;
    }

    #[cfg(test)]
    pub(crate) fn tooltip(&self) -> &str {
        &self.tooltip
    }

    #[cfg(test)]
    pub(crate) fn unread_count(&self) -> usize {
        self.unread_count
    }

    #[cfg(all(target_os = "windows", not(test)))]
    pub(crate) fn dispatch(action: TrayAction, cx: &mut App) {
        match action {
            TrayAction::Show => crate::ui::windows::reopen(cx),
            TrayAction::NewWindow => crate::ui::windows::open_at(cx, None, None),
            TrayAction::ToggleCaffeine => {
                if cx.has_global::<crate::ui::caffeine::CaffeineState>() {
                    cx.update_global::<crate::ui::caffeine::CaffeineState, _>(|c, _| {
                        c.cycle(false);
                    });
                    cx.refresh_windows();
                }
            }
            TrayAction::OpenSettings => {
                crate::ui::settings_window::open_or_focus(
                    crate::ui::settings::SettingsSection::General,
                    cx,
                );
            }
            TrayAction::Quit => {
                if cx.has_global::<Self>() {
                    cx.update_global::<Self, _>(|t, _| t.shutdown());
                }
                cx.quit();
            }
        }
    }
}

#[cfg(all(target_os = "windows", not(test)))]
mod win_native {
    use std::sync::{Mutex, OnceLock};

    use lyrel_ui_base::i18n::{L10nKey, t};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
        Shell_NotifyIconW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, HWND_MESSAGE, IDI_APPLICATION, LoadIconW,
        MF_SEPARATOR, MF_STRING, MSG, PostMessageW, SetForegroundWindow, TPM_BOTTOMALIGN,
        TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP,
        WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDPROC,
    };

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: WNDPROC,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: *mut core::ffi::c_void,
        h_icon: *mut core::ffi::c_void,
        h_cursor: *mut core::ffi::c_void,
        hbr_background: *mut core::ffi::c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn RegisterClassW(lpwndclass: *const WndClassW) -> u16;
    }

    use super::TrayAction;

    const WM_TRAY_CALLBACK: u32 = WM_APP + 0x4C;
    const WM_TRAY_SYNC: u32 = WM_APP + 0x4D;
    const TRAY_UID: u32 = 1;

    const CMD_SHOW: usize = 1001;
    const CMD_NEW_WIN: usize = 1002;
    const CMD_CAFFEINE: usize = 1003;
    const CMD_SETTINGS: usize = 1004;
    const CMD_QUIT: usize = 1005;

    struct SharedTrayCmd {
        want_visible: bool,
        added: bool,
        tooltip: String,
        hwnd: isize,
        tx: smol::channel::Sender<TrayAction>,
    }

    static TRAY_STATE: OnceLock<Mutex<SharedTrayCmd>> = OnceLock::new();

    pub(super) fn ensure_started() -> Option<smol::channel::Receiver<TrayAction>> {
        if TRAY_STATE.get().is_some() {
            return None;
        }
        let (tx, rx) = smol::channel::unbounded();
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<isize>(1);
        let _ = TRAY_STATE.set(Mutex::new(SharedTrayCmd {
            want_visible: false,
            added: false,
            tooltip: "Lyrel".into(),
            hwnd: 0,
            tx,
        }));

        std::thread::Builder::new()
            .name("lyrel-win32-tray".into())
            .spawn(move || unsafe {
                let hinstance = GetModuleHandleW(std::ptr::null());
                let class_name: Vec<u16> = "LyrelNextTrayMsgWindow\0".encode_utf16().collect();
                let wc = WndClassW {
                    style: 0,
                    lpfn_wnd_proc: Some(tray_wnd_proc),
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance: hinstance,
                    h_icon: std::ptr::null_mut(),
                    h_cursor: std::ptr::null_mut(),
                    hbr_background: std::ptr::null_mut(),
                    lpsz_menu_name: std::ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                };
                let _ = RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                );
                let _ = ready_tx.send(hwnd as isize);
                if hwnd.is_null() {
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .ok()?;

        if let Ok(hwnd) = ready_rx.recv_timeout(std::time::Duration::from_secs(2))
            && let Some(lock) = TRAY_STATE.get()
            && let Ok(mut guard) = lock.lock()
        {
            guard.hwnd = hwnd;
        }
        Some(rx)
    }

    pub(super) fn sync(enabled: bool, tooltip: &str) -> bool {
        let Some(lock) = TRAY_STATE.get() else {
            return false;
        };
        let hwnd = {
            let Ok(mut guard) = lock.lock() else {
                return false;
            };
            guard.want_visible = enabled;
            guard.tooltip = tooltip.to_owned();
            guard.hwnd
        };
        if hwnd == 0 {
            return false;
        }
        unsafe {
            let _ = PostMessageW(hwnd as HWND, WM_TRAY_SYNC, 0, 0);
        }
        true
    }

    unsafe fn apply_icon_sync(hwnd: HWND) {
        let Some(lock) = TRAY_STATE.get() else {
            return;
        };
        let Ok(mut guard) = lock.lock() else {
            return;
        };
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = TRAY_UID;

        if !guard.want_visible {
            if guard.added {
                unsafe {
                    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                }
                guard.added = false;
            }
            return;
        }

        let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
        // Resource ID 1 is embedded by `winresource` in `build.rs`.
        let mut hicon = unsafe { LoadIconW(hinstance, std::ptr::dangling::<u16>()) };
        if hicon.is_null() {
            hicon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
        }
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = hicon;
        for (dst, src) in nid
            .szTip
            .iter_mut()
            .take(127)
            .zip(guard.tooltip.encode_utf16())
        {
            *dst = src;
        }

        let op = if guard.added { NIM_MODIFY } else { NIM_ADD };
        let ok = unsafe { Shell_NotifyIconW(op, &nid) } != 0;
        if ok {
            guard.added = true;
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let hmenu = unsafe { CreatePopupMenu() };
        if hmenu.is_null() {
            return;
        }
        let show_lbl = wide(t(L10nKey::AppMenuShowAll));
        let new_lbl = wide(t(L10nKey::CmdNewWindow));
        let caf_lbl = wide(t(L10nKey::StatusCaffeineTitle));
        let set_lbl = wide(t(L10nKey::CmdSettings));
        let quit_lbl = wide(t(L10nKey::CmdQuitLyrel));

        unsafe {
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SHOW, show_lbl.as_ptr());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_NEW_WIN, new_lbl.as_ptr());
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_CAFFEINE, caf_lbl.as_ptr());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_SETTINGS, set_lbl.as_ptr());
            let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, std::ptr::null());
            let _ = AppendMenuW(hmenu, MF_STRING, CMD_QUIT, quit_lbl.as_ptr());

            let mut pt = POINT { x: 0, y: 0 };
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenu(
                hmenu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                std::ptr::null(),
            ) as usize;
            let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
            let _ = DestroyMenu(hmenu);

            let action = match cmd {
                CMD_SHOW => Some(TrayAction::Show),
                CMD_NEW_WIN => Some(TrayAction::NewWindow),
                CMD_CAFFEINE => Some(TrayAction::ToggleCaffeine),
                CMD_SETTINGS => Some(TrayAction::OpenSettings),
                CMD_QUIT => Some(TrayAction::Quit),
                _ => None,
            };
            if let Some(act) = action
                && let Some(lock) = TRAY_STATE.get()
                && let Ok(guard) = lock.lock()
            {
                let _ = guard.tx.try_send(act);
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_TRAY_SYNC => {
                unsafe { apply_icon_sync(hwnd) };
                0
            }
            WM_TRAY_CALLBACK => {
                let event = (lparam as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        if let Some(lock) = TRAY_STATE.get()
                            && let Ok(guard) = lock.lock()
                        {
                            let _ = guard.tx.try_send(TrayAction::Show);
                        }
                    }
                    WM_RBUTTONUP => unsafe {
                        show_context_menu(hwnd);
                    },
                    _ => {}
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_state_updates_tooltip_with_unread_badge_count() {
        let mut tray = TrayState::default();
        assert!(!tray.is_enabled());
        tray.set_enabled(true);
        assert!(tray.is_enabled());
        assert!(tray.can_retire_to_tray());
        tray.set_unread_count(3);
        assert_eq!(tray.unread_count(), 3);
        assert!(tray.tooltip().contains("3 unread"));
        tray.set_unread_count(0);
        assert!(!tray.tooltip().contains("unread"));
    }
}
