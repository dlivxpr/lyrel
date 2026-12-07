//! Native child-window focus reclamation for Windows.

use gpui_kit::Window;

/// Returns Win32 keyboard focus to `window`'s parent HWND when one of its
/// native child surfaces (such as WebView2) currently owns focus.
///
/// GPUI's Windows backend does not call `SetFocus(hwnd)` on `WM_LBUTTONDOWN`
/// or `window.focus(...)`: once a child HWND takes focus, clicking another GPUI
/// control updates GPUI's internal focus handle while Windows keeps routing
/// `WM_KEYDOWN` / `WM_CHAR` to the child HWND. Checking `IsChild(parent,
/// focused)` guarantees this never steals focus from another top-level window.
pub(crate) fn reclaim_native_window_focus(window: &Window) -> bool {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Foundation::HWND;

        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return false;
        };
        let RawWindowHandle::Win32(handle) = handle.as_raw() else {
            return false;
        };
        // SAFETY: `window` is alive on the UI thread for the duration of this call.
        unsafe { reclaim_child_hwnd_focus(handle.hwnd.get() as HWND) }
    }
    #[cfg(not(windows))]
    {
        let _ = window;
        false
    }
}

#[cfg(windows)]
unsafe fn reclaim_child_hwnd_focus(parent: windows_sys::Win32::Foundation::HWND) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::IsChild;

    if parent.is_null() {
        return false;
    }
    let focused = unsafe { GetFocus() };
    if focused.is_null() || focused == parent {
        return false;
    }
    if unsafe { IsChild(parent, focused) } == 0 {
        return false;
    }
    unsafe { !SetFocus(parent).is_null() }
}

#[cfg(all(test, windows))]
mod tests {
    use super::reclaim_child_hwnd_focus;

    #[test]
    fn reclaim_child_hwnd_focus_returns_keyboard_focus_only_from_descendants() {
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_CHILD, WS_POPUP,
        };

        let static_class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let empty: Vec<u16> = "\0".encode_utf16().collect();

        struct OwnedHwnd(HWND);
        impl Drop for OwnedHwnd {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
        }

        let parent = OwnedHwnd(unsafe {
            CreateWindowExW(
                0,
                static_class.as_ptr(),
                empty.as_ptr(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        });
        assert!(!parent.0.is_null(), "parent HWND must be created");

        let child = OwnedHwnd(unsafe {
            CreateWindowExW(
                0,
                static_class.as_ptr(),
                empty.as_ptr(),
                WS_CHILD,
                0,
                0,
                50,
                50,
                parent.0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        });
        assert!(!child.0.is_null(), "child HWND must be created");

        // Mirrors WebView2's nested host -> Chrome_WidgetWin_0 -> render widget hierarchy.
        let grandchild = OwnedHwnd(unsafe {
            CreateWindowExW(
                0,
                static_class.as_ptr(),
                empty.as_ptr(),
                WS_CHILD,
                0,
                0,
                50,
                50,
                child.0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        });
        assert!(!grandchild.0.is_null(), "grandchild HWND must be created");

        let unrelated = OwnedHwnd(unsafe {
            CreateWindowExW(
                0,
                static_class.as_ptr(),
                empty.as_ptr(),
                WS_POPUP,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        });
        assert!(!unrelated.0.is_null(), "unrelated HWND must be created");

        unsafe {
            SetFocus(grandchild.0);
            assert_eq!(GetFocus(), grandchild.0);
            assert!(
                reclaim_child_hwnd_focus(parent.0),
                "focus held by a descendant child HWND must be reclaimed"
            );
            assert_eq!(GetFocus(), parent.0);

            assert!(
                !reclaim_child_hwnd_focus(parent.0),
                "reclaiming when parent already holds focus is a no-op"
            );
            assert_eq!(GetFocus(), parent.0);

            SetFocus(unrelated.0);
            assert_eq!(GetFocus(), unrelated.0);
            assert!(
                !reclaim_child_hwnd_focus(parent.0),
                "focus held by an unrelated top-level window must not be stolen"
            );
            assert_eq!(GetFocus(), unrelated.0);
        }
    }
}
