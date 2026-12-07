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

use crate as conpty_files;

type CreatePseudoConsoleFn = unsafe extern "system" fn(
    size: COORD,
    h_input: HANDLE,
    h_output: HANDLE,
    dw_flags: u32,
    ph_pc: *mut HPCON,
) -> i32;
type ResizePseudoConsoleFn = unsafe extern "system" fn(h_pc: HPCON, size: COORD) -> i32;
type ClosePseudoConsoleFn = unsafe extern "system" fn(h_pc: HPCON);

#[derive(Clone, Copy)]
pub struct ConPtyApi {
    pub create: CreatePseudoConsoleFn,
    pub resize: ResizePseudoConsoleFn,
    pub close: ClosePseudoConsoleFn,
}

static SERVER_RUNTIME: OnceLock<PathBuf> = OnceLock::new();
static CONPTY_API: OnceLock<ConPtyApi> = OnceLock::new();

fn executable_directory() -> io::Result<PathBuf> {
    std::env::current_exe()?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::other("ConPTY executable directory is unavailable"))
}

fn install_root_for_versioned_helper(exe_dir: &Path) -> Option<&Path> {
    let next_dir = exe_dir.parent()?;
    if !next_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("next"))
    {
        return None;
    }
    let server_dir = next_dir.parent()?;
    if !server_dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("server"))
    {
        return None;
    }
    server_dir.parent()
}

fn resolve_runtime_dir_for_exe(exe_dir: &Path, allow_flat: bool) -> io::Result<PathBuf> {
    // 1. Direct sibling `conpty/` directory (desktop root or Cargo staging layout).
    //    A damaged private layout never falls back.
    match exe_dir.join("conpty").symlink_metadata() {
        Ok(_) => return Ok(conpty_files::runtime_directory(exe_dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // 2. Versioned Next helper under `<install_dir>/server/next/<version>/` uses
    //    the install root's pinned `<install_dir>/conpty/<packageVersion>/`.
    if let Some(install_root) = install_root_for_versioned_helper(exe_dir) {
        match install_root.join("conpty").symlink_metadata() {
            Ok(_) => return Ok(conpty_files::runtime_directory(install_root)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    // 3. Remote Windows server ZIPs are flat (`conpty.dll` beside the binary).
    if allow_flat {
        Ok(exe_dir.to_path_buf())
    } else {
        Ok(conpty_files::runtime_directory(exe_dir))
    }
}

pub fn select_server_runtime() -> io::Result<()> {
    let directory = executable_directory()?;
    let runtime = resolve_runtime_dir_for_exe(&directory, true)?;
    SERVER_RUNTIME
        .set(runtime)
        .map_err(|_| io::Error::other("ConPTY server runtime was already selected"))
}

pub fn ensure_prepared() -> io::Result<()> {
    static LOADED: LazyLock<Result<(), String>> = LazyLock::new(|| {
        let directory = match SERVER_RUNTIME.get() {
            Some(directory) => directory.clone(),
            None => {
                let exe_dir = executable_directory().map_err(|e| e.to_string())?;
                resolve_runtime_dir_for_exe(&exe_dir, false).map_err(|e| e.to_string())?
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

pub fn api() -> io::Result<ConPtyApi> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_root(label: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "lyrel-conpty-test-{}-{}-{n}",
            label,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_versioned_helper_conpty_from_install_root() {
        let root = temp_root("versioned");
        let helper_dir = root.join("server").join("next").join("0.1.0");
        std::fs::create_dir_all(&helper_dir).unwrap();
        std::fs::create_dir_all(conpty_files::runtime_directory(&root)).unwrap();

        assert_eq!(
            resolve_runtime_dir_for_exe(&helper_dir, false).unwrap(),
            conpty_files::runtime_directory(&root)
        );
        assert_eq!(
            resolve_runtime_dir_for_exe(&helper_dir, true).unwrap(),
            conpty_files::runtime_directory(&root)
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolves_flat_server_dir_when_no_conpty_dir_exists() {
        let root = temp_root("flat");
        assert_eq!(resolve_runtime_dir_for_exe(&root, true).unwrap(), root);
        assert_eq!(
            resolve_runtime_dir_for_exe(&root, false).unwrap(),
            conpty_files::runtime_directory(&root)
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
