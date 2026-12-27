//! Windows owner-only security descriptor helpers built from the current process user SID.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows_sys::Win32::Security::{
    DACL_SECURITY_INFORMATION, GetTokenInformation, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// Owned Win32 security descriptor freed with `LocalFree` on drop.
pub struct OwnedSecurityDescriptor {
    raw: PSECURITY_DESCRIPTOR,
}

impl OwnedSecurityDescriptor {
    /// Returns the raw `PSECURITY_DESCRIPTOR` pointer for Win32 API calls.
    pub fn as_raw(&self) -> PSECURITY_DESCRIPTOR {
        self.raw
    }
}

impl Drop for OwnedSecurityDescriptor {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`
            // or `GetSecurityInfo` and has not been freed yet.
            unsafe {
                LocalFree(self.raw);
            }
        }
    }
}

/// Returns the string SID (e.g. `S-1-5-21-...`) of the current process token user.
pub fn current_user_sid_string() -> io::Result<String> {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: `GetCurrentProcess` returns a pseudo-handle valid for the process lifetime.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let result = read_token_user_sid(token);
    // SAFETY: `token` was opened by `OpenProcessToken`.
    unsafe {
        CloseHandle(token);
    }
    result
}

fn read_token_user_sid(token: HANDLE) -> io::Result<String> {
    let mut needed: u32 = 0;
    // SAFETY: First call queries required buffer size with null output pointer.
    unsafe {
        GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
    }
    if needed == 0 {
        return Err(io::Error::last_os_error());
    }

    let mut buffer = vec![0u64; (needed as usize).div_ceil(8)];
    // SAFETY: `buffer` is 8-byte aligned and at least `needed` bytes long.
    let ok = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    // SAFETY: `GetTokenInformation(TokenUser)` initializes a `TOKEN_USER` at buffer start.
    let token_user = unsafe { &*(buffer.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_wstr: *mut u16 = ptr::null_mut();
    // SAFETY: `token_user.User.Sid` points into `buffer`, which remains alive across this call.
    if unsafe { ConvertSidToStringSidW(token_user.User.Sid, &mut sid_wstr) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sid_str = unsafe { read_wide_nul_string(sid_wstr) };
    // SAFETY: `sid_wstr` was allocated by `ConvertSidToStringSidW`.
    unsafe {
        LocalFree(sid_wstr.cast());
    }
    Ok(sid_str)
}

/// Builds a protected owner-only DACL SDDL string for leaf objects (pipes, files): `D:P(A;;GA;;;<user-sid>)`.
pub fn owner_only_sddl(user_sid: &str) -> String {
    format!("D:P(A;;GA;;;{user_sid})")
}

/// Builds a protected owner-only inheritable DACL SDDL string for directories: `D:P(A;OICI;GA;;;<user-sid>)`.
pub fn owner_only_dir_sddl(user_sid: &str) -> String {
    format!("D:P(A;OICI;GA;;;{user_sid})")
}

/// Creates a Win32 security descriptor granting full access strictly to the current user SID.
pub fn owner_only_security_descriptor() -> io::Result<(OwnedSecurityDescriptor, String)> {
    let sid = current_user_sid_string()?;
    security_descriptor_from_sddl(owner_only_sddl(&sid))
}

fn security_descriptor_from_sddl(sddl: String) -> io::Result<(OwnedSecurityDescriptor, String)> {
    let wide = to_wide_nul(OsStr::new(&sddl));
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `wide` is NUL-terminated UTF-16 and `sd` receives a LocalAlloc'd descriptor.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((OwnedSecurityDescriptor { raw: sd }, sddl))
}

/// Applies the protected owner-only DACL (`D:P(A;;GA;;;<user-sid>)`) to an existing file.
pub fn apply_owner_only_file_dacl(path: &Path) -> io::Result<()> {
    let sid = current_user_sid_string()?;
    let (sd, _) = security_descriptor_from_sddl(owner_only_sddl(&sid))?;
    apply_sd_dacl_to_path(path, &sd)
}

/// Applies the protected owner-only inheritable DACL (`D:P(A;OICI;GA;;;<user-sid>)`) to a directory
/// so existing and future children retain owner full access instead of inheriting an empty DACL.
pub fn apply_owner_only_dir_dacl(path: &Path) -> io::Result<()> {
    let sid = current_user_sid_string()?;
    let (sd, _) = security_descriptor_from_sddl(owner_only_dir_sddl(&sid))?;
    apply_sd_dacl_to_path(path, &sd)
}

fn apply_sd_dacl_to_path(path: &Path, sd: &OwnedSecurityDescriptor) -> io::Result<()> {
    let mut dacl = ptr::null_mut();
    let mut dacl_present = 0;
    let mut dacl_defaulted = 0;
    // SAFETY: `sd.as_raw()` is a valid self-relative security descriptor.
    let ok = unsafe {
        windows_sys::Win32::Security::GetSecurityDescriptorDacl(
            sd.as_raw(),
            &mut dacl_present,
            &mut dacl,
            &mut dacl_defaulted,
        )
    };
    if ok == 0 || dacl_present == 0 || dacl.is_null() {
        return Err(io::Error::last_os_error());
    }

    let wide_path = to_wide_nul(path.as_os_str());
    // SAFETY: `wide_path` is NUL-terminated and `dacl` lives inside `sd`.
    let status = unsafe {
        SetNamedSecurityInfoW(
            wide_path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    Ok(())
}

/// Converts a kernel/pipe/file handle's DACL to an SDDL string for verification.
///
/// # Safety
/// `handle` must be a valid open Win32 kernel/file/pipe object handle.
pub unsafe fn query_handle_dacl_sddl(handle: HANDLE) -> io::Result<String> {
    let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: `handle` is an open Win32 kernel object handle queried only for its DACL.
    let status = unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let _guard = OwnedSecurityDescriptor { raw: sd };

    let mut sddl_ptr: *mut u16 = ptr::null_mut();
    let mut sddl_len: u32 = 0;
    // SAFETY: `sd` is valid until `_guard` drops; `sddl_ptr` is freed via `LocalFree`.
    let ok = unsafe {
        windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut sddl_ptr,
            &mut sddl_len,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let sddl = unsafe { read_wide_nul_string(sddl_ptr) };
    // SAFETY: `sddl_ptr` was allocated by `ConvertSecurityDescriptorToStringSecurityDescriptorW`.
    unsafe {
        LocalFree(sddl_ptr.cast());
    }
    Ok(sddl)
}

/// Encodes an OS string as a NUL-terminated UTF-16 vector.
pub fn to_wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Reads a NUL-terminated UTF-16 pointer into a Rust `String`.
///
/// # Safety
/// `ptr` must be non-null and point to a NUL-terminated UTF-16 buffer valid for reading.
unsafe fn read_wide_nul_string(ptr: *const u16) -> String {
    let mut len = 0usize;
    // SAFETY: Caller guarantees `ptr` is NUL-terminated and readable.
    unsafe {
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        String::from_utf16_lossy(slice)
    }
}
