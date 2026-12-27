//! Atomic private file persistence with Windows transient-lock retry (`250ms` / `10ms`).

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;

/// Maximum retry duration for Windows `EPERM`/`EBUSY`/`EACCES` sharing violations.
pub const ATOMIC_RETRY_BUDGET: Duration = Duration::from_millis(250);

/// Sleep step between Windows retry attempts.
pub const ATOMIC_RETRY_STEP: Duration = Duration::from_millis(10);

/// POSIX permission mode for private daemon directories.
pub const PRIVATE_DIRECTORY_MODE: u32 = 0o700;

/// POSIX permission mode for private daemon files (DB, WAL/SHM, locks, JSON state).
pub const PRIVATE_FILE_MODE: u32 = 0o600;

/// Target platform category controlling retry semantics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlatformKind {
    /// Linux, macOS, and other POSIX platforms.
    Posix,
    /// Windows (applies bounded retry on transient access/sharing errors).
    Windows,
}

/// Returns the compiled platform category.
pub const fn current_platform() -> PlatformKind {
    if cfg!(windows) {
        PlatformKind::Windows
    } else {
        PlatformKind::Posix
    }
}

/// Errors produced by atomic private filesystem operations.
#[derive(Debug, Error)]
pub enum AtomicFsError {
    /// Underlying filesystem error.
    #[error("atomic filesystem error: {0}")]
    Io(#[from] io::Error),
    /// JSON serialization error when persisting structured state.
    #[error("failed to serialize JSON for atomic write: {0}")]
    Json(#[from] serde_json::Error),
}

/// Low-level filesystem & clock abstraction enabling deterministic retry testing.
pub trait FsOps {
    /// Platform governing retry behavior.
    fn platform(&self) -> PlatformKind;
    /// Ensures `path` exists as a private (`0700` / owner-only) directory.
    fn ensure_private_dir(&self, path: &Path) -> io::Result<()>;
    /// Creates `temp_path` with private permissions, writes `data`, calls `sync_all`, and closes it.
    fn write_temp_and_sync(&self, temp_path: &Path, data: &[u8]) -> io::Result<()>;
    /// Atomically replaces `to` with `from`.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// Removes `path` if it exists; ignores `NotFound`.
    fn remove_file_if_exists(&self, path: &Path) -> io::Result<()>;
    /// Reads all bytes from `path`.
    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Returns elapsed time since the start of the operation.
    fn elapsed(&self) -> Duration;
    /// Sleeps for `duration`.
    fn sleep(&self, duration: Duration);
}

struct SystemFsOps {
    start: Instant,
}

impl SystemFsOps {
    fn new() -> Self {
        Self {
            start: Instant::now(),
        }
    }
}

impl FsOps for SystemFsOps {
    fn platform(&self) -> PlatformKind {
        current_platform()
    }

    fn ensure_private_dir(&self, path: &Path) -> io::Result<()> {
        ensure_private_dir(path)
    }

    fn write_temp_and_sync(&self, temp_path: &Path, data: &[u8]) -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(PRIVATE_FILE_MODE);
        }
        let mut file = opts.open(temp_path)?;
        let write_res = (|| {
            file.write_all(data)?;
            file.sync_all()?;
            Ok::<(), io::Error>(())
        })();
        drop(file);
        write_res?;
        ensure_private_file(temp_path)?;
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove_file_if_exists(&self, path: &Path) -> io::Result<()> {
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        fs::read(path)
    }

    fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Ensures `path` exists with owner-only (`0700` on POSIX) permissions.
pub fn ensure_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        use std::os::unix::fs::PermissionsExt;
        if !path.exists() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(PRIVATE_DIRECTORY_MODE)
                .create(path)?;
        }
        let perms = fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE);
        fs::set_permissions(path, perms)?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(path)?;
        #[cfg(windows)]
        {
            // Best-effort owner-only inheritable DACL; ignore errors on filesystems without ACL support.
            let _ = crate::win_security::apply_owner_only_dir_dacl(path);
        }
    }
    Ok(())
}

/// Tightens an existing file to `0600` (POSIX) or owner-only DACL (Windows).
/// Ignores `NotFound` so callers can pass optional sidecars like `-wal` and `-shm`.
pub fn ensure_private_file(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        match fs::set_permissions(path, fs::Permissions::from_mode(PRIVATE_FILE_MODE)) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err),
        }
    }
    #[cfg(windows)]
    {
        if !path.exists() {
            return Ok(());
        }
        let _ = crate::win_security::apply_owner_only_file_dacl(path);
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Ok(())
    }
}

/// Creates an empty private file (`O_CREAT | O_EXCL`, `0600` / owner-only) if it does not exist.
/// Never opens an already-existing file, preserving POSIX `fcntl` lock state.
pub fn create_private_file_if_missing(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_private_dir(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(PRIVATE_FILE_MODE);
    }
    match opts.open(path) {
        Ok(file) => {
            drop(file);
            ensure_private_file(path)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

/// Writes `data` atomically to `path` via a same-directory private temp file + `sync_all` + rename.
pub fn write_file_atomic(path: &Path, data: &[u8]) -> Result<(), AtomicFsError> {
    let ops = SystemFsOps::new();
    write_file_atomic_with_ops(path, data, &ops)
}

/// Serializes `value` as pretty JSON and writes it atomically to `path`.
pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), AtomicFsError> {
    let bytes = serde_json::to_vec_pretty(value)?;
    write_file_atomic(path, &bytes)
}

/// Reads `path`, retrying transient Windows sharing/access errors within `250ms`.
pub fn read_file_with_retry(path: &Path) -> Result<Vec<u8>, AtomicFsError> {
    let ops = SystemFsOps::new();
    read_file_with_retry_with_ops(path, &ops)
}

/// Writes `data` atomically using the provided [`FsOps`] implementation.
pub fn write_file_atomic_with_ops(
    path: &Path,
    data: &[u8],
    ops: &dyn FsOps,
) -> Result<(), AtomicFsError> {
    reject_symlink_target(path)?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    ops.ensure_private_dir(parent)?;

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_owned());
    let temp_path = parent.join(format!(
        ".{file_name}.{}.{}.tmp",
        std::process::id(),
        Uuid::new_v4()
    ));

    let write_result = ops.write_temp_and_sync(&temp_path, data);
    if let Err(err) = write_result {
        let _ = ops.remove_file_if_exists(&temp_path);
        return Err(AtomicFsError::Io(err));
    }

    let rename_result = retry_windows_io(ops, || {
        reject_symlink_target_io(path)?;
        ops.rename(&temp_path, path)
    });
    if let Err(err) = rename_result {
        let _ = ops.remove_file_if_exists(&temp_path);
        return Err(AtomicFsError::Io(err));
    }

    Ok(())
}

/// Reads `path` using the provided [`FsOps`] implementation with Windows retry semantics.
pub fn read_file_with_retry_with_ops(
    path: &Path,
    ops: &dyn FsOps,
) -> Result<Vec<u8>, AtomicFsError> {
    retry_windows_io(ops, || ops.read_file(path)).map_err(AtomicFsError::Io)
}

fn retry_windows_io<T, F>(ops: &dyn FsOps, mut action: F) -> io::Result<T>
where
    F: FnMut() -> io::Result<T>,
{
    loop {
        match action() {
            Ok(value) => return Ok(value),
            Err(err) => {
                if ops.platform() != PlatformKind::Windows || !is_retryable_windows_error(&err) {
                    return Err(err);
                }
                let elapsed = ops.elapsed();
                if elapsed >= ATOMIC_RETRY_BUDGET {
                    return Err(err);
                }
                let remaining = ATOMIC_RETRY_BUDGET - elapsed;
                ops.sleep(ATOMIC_RETRY_STEP.min(remaining));
            }
        }
    }
}

/// Returns whether `err` represents a transient `EPERM`/`EBUSY`/`EACCES` lock on Windows.
pub fn is_retryable_windows_error(err: &io::Error) -> bool {
    if err.kind() == io::ErrorKind::PermissionDenied {
        return true;
    }
    #[cfg(windows)]
    {
        // Windows: ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION (33)
        matches!(err.raw_os_error(), Some(5 | 32 | 33))
    }
    #[cfg(unix)]
    {
        // POSIX: EPERM (1), EACCES (13), EBUSY (16)
        matches!(err.raw_os_error(), Some(1 | 13 | 16))
    }
    #[cfg(not(any(windows, unix)))]
    {
        false
    }
}

/// Opens a file with `O_CREAT | O_EXCL` and private permissions for callers writing locks.
pub fn open_exclusive_private_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_private_dir(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.write(true).read(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(PRIVATE_FILE_MODE);
    }
    opts.open(path)
}

fn reject_symlink_target_io(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("refusing atomic write to symlink '{}'", path.display()),
        )),
        #[cfg(windows)]
        Ok(meta) => {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing atomic write to reparse point '{}'",
                        path.display()
                    ),
                ));
            }
            Ok(())
        }
        #[cfg(not(windows))]
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn reject_symlink_target(path: &Path) -> Result<(), AtomicFsError> {
    reject_symlink_target_io(path).map_err(AtomicFsError::Io)
}
