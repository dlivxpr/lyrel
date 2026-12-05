use std::io;
use std::os::windows::{
    ffi::OsStrExt as _,
    io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
};
use std::path::Path;
use std::ptr::null_mut;

use anyhow::{Context, Result, bail};
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerSid,
    WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

struct LocalAllocation(*mut std::ffi::c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns a Win32 LocalAlloc result.
        unsafe {
            LocalFree(self.0);
        }
    }
}

fn process_user() -> Result<Vec<usize>> {
    let mut raw = null_mut();
    // SAFETY: the current-process pseudo handle is valid, and raw is writable.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw) } == 0 {
        return Err(io::Error::last_os_error()).context("opening Next Runtime process token");
    }
    let token = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut length = 0;
    // SAFETY: a zero-sized probe obtains the required token buffer size.
    unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut length);
    }
    if length == 0 {
        return Err(io::Error::last_os_error()).context("reading Next Runtime user SID size");
    }
    let mut user = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    // SAFETY: the aligned writable buffer holds length bytes including TOKEN_USER and its SID.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            user.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error()).context("reading Next Runtime user SID");
    }
    Ok(user)
}

pub(super) fn create_private(dir: &Path) -> Result<()> {
    if let Some(parent) = dir.parent().filter(|parent| !parent.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let user = process_user()?;
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let mut name = null_mut();
    // SAFETY: the SID borrows user, and the conversion returns an allocated NUL-terminated SID.
    if unsafe { ConvertSidToStringSidW(user_sid, &mut name) } == 0 {
        return Err(io::Error::last_os_error()).context("formatting Next state directory user SID");
    }
    let _name = LocalAllocation(name.cast());
    let len = (0..)
        .find(|index| unsafe { *name.add(*index) } == 0)
        .unwrap();
    let user = String::from_utf16(unsafe { std::slice::from_raw_parts(name, len) })?;
    let policy: Vec<u16> =
        format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)")
            .encode_utf16()
            .chain([0])
            .collect();
    let mut raw = null_mut();
    // SAFETY: the descriptor string is NUL-terminated and the allocator result is owned below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            policy.as_ptr(),
            1,
            &mut raw,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error())
            .context("creating Next state directory access policy");
    }
    let _policy = LocalAllocation(raw);
    let attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: raw,
        bInheritHandle: 0,
    };
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: path and the descriptor referenced by attributes remain alive through this call.
    if unsafe { CreateDirectoryW(path.as_ptr(), &attributes) } == 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error).context("creating private Next state directory");
        }
    }
    Ok(())
}

pub(super) fn check_private(dir: &Path) -> Result<()> {
    let user = process_user()?;
    let user_sid = unsafe { (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
    let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let (mut owner, mut acl, mut descriptor) = (null_mut(), null_mut::<ACL>(), null_mut());
    // SAFETY: path is a NUL-terminated name and the returned pointers borrow the descriptor.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            &mut acl,
            null_mut(),
            &mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32))
            .context("reading Next state directory access policy");
    }
    let _descriptor = LocalAllocation(descriptor);
    // SAFETY: the two SIDs remain live in their owner/token buffers.
    if owner.is_null() || acl.is_null() || unsafe { EqualSid(owner, user_sid) } == 0 {
        bail!("Next state directory needs an owner-only access policy");
    }
    // SAFETY: Windows supplied a valid ACL owned by the live descriptor.
    for index in 0..unsafe { (*acl).AceCount } {
        let mut ace = null_mut();
        if unsafe { GetAce(acl, u32::from(index), &mut ace) } == 0 {
            return Err(io::Error::last_os_error())
                .context("reading Next state directory access entry");
        }
        let ace_type = unsafe { (*ace.cast::<ACE_HEADER>()).AceType };
        match ace_type {
            // ACCESS_ALLOWED_ACE_TYPE. Explicit denials cannot grant access.
            0 => {
                let sid = unsafe {
                    (&raw const (*ace.cast::<ACCESS_ALLOWED_ACE>()).SidStart)
                        .cast_mut()
                        .cast()
                };
                if unsafe { EqualSid(sid, user_sid) } == 0
                    && ![
                        WinLocalSystemSid,
                        WinBuiltinAdministratorsSid,
                        WinCreatorOwnerSid,
                    ]
                    .into_iter()
                    .any(|known| unsafe { IsWellKnownSid(sid, known) } != 0)
                {
                    bail!(
                        "Next state directory permits another user; choose a private directory under your profile"
                    );
                }
            }
            1 => {}
            _ => bail!("Next state directory uses an unsupported Windows access policy"),
        }
    }
    Ok(())
}
