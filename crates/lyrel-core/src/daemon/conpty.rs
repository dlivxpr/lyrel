//! Load only the verified ConPTY runtime, even when PATH has another copy.
use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE};
use windows_sys::Win32::System::Console::{COORD, HPCON};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    LoadLibraryW,
};

use crate::conpty_files;

pub(crate) type CreatePseudoConsoleFn = unsafe extern "system" fn(
    size: COORD,
    h_input: HANDLE,
    h_output: HANDLE,
    dw_flags: u32,
    ph_pc: *mut HPCON,
) -> i32;
pub(crate) type ResizePseudoConsoleFn = unsafe extern "system" fn(h_pc: HPCON, size: COORD) -> i32;
pub(crate) type ClosePseudoConsoleFn = unsafe extern "system" fn(h_pc: HPCON);

#[derive(Clone, Copy)]
pub(crate) struct ConPtyApi {
    pub(crate) create: CreatePseudoConsoleFn,
    pub(crate) resize: ResizePseudoConsoleFn,
    pub(crate) close: ClosePseudoConsoleFn,
}

static SERVER_RUNTIME: OnceLock<PathBuf> = OnceLock::new();
static CONPTY_API: OnceLock<ConPtyApi> = OnceLock::new();

fn executable_directory() -> io::Result<PathBuf> {
    std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("ConPTY executable directory is unavailable"))
}

pub(super) fn select_server_runtime() -> io::Result<()> {
    let directory = executable_directory()?;
    // Remote Windows server ZIPs are flat. Development binaries instead use
    // Cargo's private staging layout. A damaged private layout never falls back.
    let runtime = match directory.join("conpty").symlink_metadata() {
        Ok(_) => conpty_files::runtime_directory(&directory),
        Err(error) if error.kind() == io::ErrorKind::NotFound => directory,
        Err(error) => return Err(error),
    };
    SERVER_RUNTIME
        .set(runtime)
        .map_err(|_| io::Error::other("ConPTY server runtime was already selected"))
}

pub(crate) fn ensure_prepared() -> io::Result<()> {
    static LOADED: LazyLock<Result<(), String>> = LazyLock::new(|| {
        let directory = match SERVER_RUNTIME.get() {
            Some(directory) => directory.clone(),
            None => {
                conpty_files::runtime_directory(&executable_directory().map_err(|e| e.to_string())?)
            }
        };
        load_pinned(&directory)
            .map_err(|e| format!("loading ConPTY from {}: {e}", directory.display()))?;
        log::info!("panes use the pinned ConPTY at {}", directory.display());
        Ok(())
    });
    LOADED.as_ref().copied().map_err(|message| {
        io::Error::other(format!(
            "{message}; {} and restart lyrel",
            conpty_files::PREPARE_HINT
        ))
    })
}

pub(crate) fn api() -> io::Result<ConPtyApi> {
    ensure_prepared()?;
    CONPTY_API
        .get()
        .copied()
        .ok_or_else(|| io::Error::other("pinned ConPTY exports were not initialized"))
}

fn load_pinned(directory: &Path) -> io::Result<()> {
    let arch = conpty_files::architecture(std::env::consts::ARCH)
        .ok_or_else(|| io::Error::other("the pinned Windows ConPTY requires x86_64"))?;
    conpty_files::read_verified(directory, arch, false)?;
    let path: Vec<_> = directory
        .join("conpty.dll")
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    // SAFETY: `path` is an absolute, NUL-terminated DLL path. Dependencies
    // resolve only beside that DLL or in System32, independently of PATH.
    let module = unsafe {
        LoadLibraryExW(
            path.as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
        )
    };
    if module.is_null() {
        return Err(io::Error::last_os_error());
    }

    // portable-pty 0.9 initializes its ConPTY table on the first openpty. It
    // looks up this basename, then silently uses kernel32 if any export is
    // missing. Verify both the actual basename resolution and all its exports.
    const BASENAME: [u16; 11] = [99, 111, 110, 112, 116, 121, 46, 100, 108, 108, 0];
    // SAFETY: the name and export strings are NUL-terminated. The owned
    // handles stay live through the checks and each failed load is balanced.
    let resolved = unsafe {
        let by_name = LoadLibraryW(BASENAME.as_ptr());
        let api = if by_name == module {
            match (
                GetProcAddress(module, c"CreatePseudoConsole".as_ptr().cast()),
                GetProcAddress(module, c"ResizePseudoConsole".as_ptr().cast()),
                GetProcAddress(module, c"ClosePseudoConsole".as_ptr().cast()),
            ) {
                (Some(create), Some(resize), Some(close)) => Some(ConPtyApi {
                    create: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        CreatePseudoConsoleFn,
                    >(create),
                    resize: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        ResizePseudoConsoleFn,
                    >(resize),
                    close: std::mem::transmute::<
                        unsafe extern "system" fn() -> isize,
                        ClosePseudoConsoleFn,
                    >(close),
                }),
                _ => None,
            }
        } else {
            None
        };
        if !by_name.is_null() {
            FreeLibrary(by_name);
        }
        if api.is_none() {
            FreeLibrary(module);
        }
        api
    };
    let Some(api) = resolved else {
        return Err(io::Error::other(
            "portable-pty could not resolve the pinned ConPTY exports",
        ));
    };
    let _ = CONPTY_API.set(api);
    // Keep the absolute-path reference until process exit, including before
    // portable-pty takes its own reference on the first pane.
    Ok(())
}
