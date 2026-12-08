//! Native taskbar / Dock numeric attention badge (`1`..`9`, `9+`) matching `main`.
//!
//! Aggregates distinct tabs across all open desktop windows that have unread
//! notifications or blocked/error program status, and renders a high-contrast
//! red numeric overlay onto Windows taskbar buttons via `ITaskbarList3` (COM)
//! and macOS `NSDockTile`.

use gpui_kit::{App, BorrowAppContext as _, Global};
use lyrel_ui_base::i18n::{L10nKey, t_fmt};

#[derive(Default)]
pub(crate) struct SystemBadgeState {
    count: usize,
    applied: Option<String>,
}

impl Global for SystemBadgeState {}

pub(crate) fn label_for(count: usize) -> Option<String> {
    match count {
        0 => None,
        1..=9 => Some(count.to_string()),
        _ => Some("9+".to_owned()),
    }
}

impl SystemBadgeState {
    pub(crate) fn init(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    pub(crate) fn sync(count: usize, cx: &mut App) {
        Self::init(cx);
        let label = label_for(count);
        let should_apply = {
            let state = cx.global::<Self>();
            state.count != count || state.applied != label
        };
        if !should_apply {
            return;
        }
        let desc = if label.is_some() {
            t_fmt(
                L10nKey::SystemBadgeTabsNeedAttention,
                &[("count", &count.to_string())],
            )
        } else {
            String::new()
        };
        let ok = apply_native(label.as_deref(), &desc, cx);
        cx.update_global::<Self, _>(|st, _| {
            st.count = count;
            if ok {
                st.applied = label;
            }
        });
    }
}

#[allow(unused_variables)]
fn apply_native(label: Option<&str>, description: &str, cx: &mut App) -> bool {
    #[cfg(test)]
    {
        return true;
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            let app = objc2_app_kit::NSApplication::sharedApplication(mtm);
            let tile = app.dockTile();
            let ns = label.map(objc2_foundation::NSString::from_str);
            tile.setBadgeLabel(ns.as_deref());
            return true;
        }
        return false;
    }
    #[cfg(all(not(test), target_os = "windows"))]
    {
        return win_badge::apply(label, description, cx);
    }
    #[cfg(all(not(test), not(any(target_os = "windows", target_os = "macos"))))]
    {
        true
    }
}

#[cfg(all(not(test), target_os = "windows"))]
mod win_badge {
    use std::ffi::c_void;

    use gpui_kit::App;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::{COLORREF, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS,
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
        DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC,
        DeleteObject, DrawTextW, Ellipse, FW_BOLD, HGDIOBJ, OUT_DEFAULT_PRECIS, SelectObject,
        SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoInitializeEx,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, DestroyIcon, HICON, ICONINFO,
    };
    use windows::core::{GUID, HRESULT, w};

    const BADGE_PX: i32 = 32;
    const BADGE_FILL: COLORREF = COLORREF(0x0020_2DC4);

    // CLSID_TaskbarList = {56FDF344-FD6D-11d0-958A-006097C9A090}
    const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    // IID_ITaskbarList3 = {EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}
    const IID_ITASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);

    #[repr(C)]
    struct ITaskbarList3Vtbl {
        // IUnknown (3)
        query_interface:
            unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        // ITaskbarList (5)
        hr_init: unsafe extern "system" fn(*mut c_void) -> HRESULT,
        add_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        delete_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        activate_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        set_active_alt: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        // ITaskbarList2 (1)
        mark_fullscreen_window: unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT,
        // ITaskbarList3 (first 10 up to SetOverlayIcon)
        set_progress_value: unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> HRESULT,
        set_progress_state: unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT,
        register_tab: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
        unregister_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
        set_tab_order: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
        set_tab_active: unsafe extern "system" fn(*mut c_void, HWND, HWND, u32) -> HRESULT,
        thumb_bar_add_buttons:
            unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
        thumb_bar_update_buttons:
            unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
        thumb_bar_set_image_list:
            unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> HRESULT,
        set_overlay_icon:
            unsafe extern "system" fn(*mut c_void, HWND, HICON, *const u16) -> HRESULT,
    }

    #[repr(C)]
    struct RawTaskbarList3 {
        lp_vtbl: *const ITaskbarList3Vtbl,
    }

    unsafe extern "system" {
        fn CoCreateInstance(
            rclsid: *const GUID,
            punkouter: *mut c_void,
            dwclscontext: u32,
            riid: *const GUID,
            ppv: *mut *mut c_void,
        ) -> HRESULT;
    }

    pub(super) fn apply(label: Option<&str>, description: &str, cx: &mut App) -> bool {
        let hwnds: Vec<HWND> = cx
            .windows()
            .into_iter()
            .filter_map(|handle| {
                handle
                    .update(cx, |_, window, _| {
                        let raw = HasWindowHandle::window_handle(window).ok()?;
                        match raw.as_raw() {
                            RawWindowHandle::Win32(w) => Some(HWND(w.hwnd.get() as _)),
                            _ => None,
                        }
                    })
                    .ok()
                    .flatten()
            })
            .collect();
        if hwnds.is_empty() {
            return false;
        }

        let icon = match label {
            Some(text) => match draw_badge_icon(text) {
                Some(ic) => ic,
                None => return false,
            },
            None => HICON::default(),
        };
        let desc_wide: Vec<u16> = description
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let ok = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let mut ptr: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(
                &CLSID_TASKBAR_LIST,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER.0,
                &IID_ITASKBAR_LIST3,
                &mut ptr,
            );
            if hr.is_ok() && !ptr.is_null() {
                let obj = ptr as *mut RawTaskbarList3;
                let vtbl = &*(*obj).lp_vtbl;
                let mut success = (vtbl.hr_init)(ptr).is_ok();
                if success {
                    for hwnd in hwnds {
                        if (vtbl.set_overlay_icon)(ptr, hwnd, icon, desc_wide.as_ptr()).is_err() {
                            success = false;
                        }
                    }
                }
                (vtbl.release)(ptr);
                success
            } else {
                false
            }
        };

        if !icon.is_invalid() && !icon.0.is_null() {
            unsafe {
                let _ = DestroyIcon(icon);
            }
        }
        ok
    }

    fn draw_badge_icon(label: &str) -> Option<HICON> {
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let header = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: BADGE_PX,
                biHeight: -BADGE_PX,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            };
            let info = BITMAPINFO {
                bmiHeader: header,
                bmiColors: [Default::default()],
            };
            let mut bits = std::ptr::null_mut::<c_void>();
            let Ok(color) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(dc);
                return None;
            };
            let mask_bits = vec![0u8; BADGE_PX as usize * 4];
            let mask = CreateBitmap(BADGE_PX, BADGE_PX, 1, 1, Some(mask_bits.as_ptr().cast()));
            let brush = CreateSolidBrush(BADGE_FILL);
            let font = CreateFontW(
                -(BADGE_PX - 10),
                0,
                0,
                0,
                FW_BOLD.0 as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                w!("Segoe UI"),
            );
            if mask.is_invalid() || brush.is_invalid() || font.is_invalid() {
                if !font.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(font.0));
                }
                if !brush.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(brush.0));
                }
                if !mask.is_invalid() {
                    let _ = DeleteObject(HGDIOBJ(mask.0));
                }
                let _ = DeleteObject(HGDIOBJ(color.0));
                let _ = DeleteDC(dc);
                return None;
            }
            let old_c = SelectObject(dc, HGDIOBJ(color.0));
            let old_b = SelectObject(dc, HGDIOBJ(brush.0));
            let old_f = SelectObject(dc, HGDIOBJ(font.0));

            let _ = Ellipse(dc, 1, 1, BADGE_PX - 1, BADGE_PX - 1);
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, COLORREF(0x00FF_FFFF));
            let mut wide: Vec<u16> = label.encode_utf16().collect();
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: BADGE_PX,
                bottom: BADGE_PX,
            };
            let _ = DrawTextW(
                dc,
                &mut wide,
                &mut rect,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            let pixels = std::slice::from_raw_parts_mut(
                bits.cast::<u8>(),
                BADGE_PX as usize * BADGE_PX as usize * 4,
            );
            for px_rgba in pixels.chunks_exact_mut(4) {
                let ink = (px_rgba[0] | px_rgba[1] | px_rgba[2]) != 0;
                px_rgba[3] = if ink { 0xFF } else { 0 };
            }

            let icon_info = ICONINFO {
                fIcon: windows::core::BOOL(1),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            let hicon = CreateIconIndirect(&icon_info).ok();

            let _ = SelectObject(dc, old_c);
            let _ = SelectObject(dc, old_f);
            let _ = SelectObject(dc, old_b);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteObject(HGDIOBJ(brush.0));
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            let _ = DeleteDC(dc);
            hicon
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn label_for_caps_at_nine_plus() {
        assert_eq!(label_for(0), None);
        assert_eq!(label_for(1).as_deref(), Some("1"));
        assert_eq!(label_for(9).as_deref(), Some("9"));
        assert_eq!(label_for(10).as_deref(), Some("9+"));
        assert_eq!(label_for(42).as_deref(), Some("9+"));
    }
}
