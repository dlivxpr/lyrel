//! Private local IPC for `lyrel-terminal-worker`:
//! - POSIX: `0700` UDS honoring macOS `103B` / Linux `107B` `sun_path` budget with 3-candidate
//!   fallback (`$LYREL_HOME/terminal-worker/sock` -> `$TMPDIR/lyrel-<uid>` -> `/tmp/lyrel-<uid>`),
//!   strictly verifying non-symlink + directory + `uid` + `0700` (NEVER `chmod`), falling back on
//!   network-fs errors.
//! - Windows: owner-only DACL Named Pipe
//!   `\\.\pipe\lyrel-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>` with full-duplex
//!   overlapped IO and bounded read timeout support.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};
use thiserror::Error;

/// macOS `sockaddr_un.sun_path` limit excluding trailing NUL (`104 - 1`).
pub const MACOS_MAX_UNIX_SOCKET_PATH_BYTES: usize = 103;

/// Linux `sockaddr_un.sun_path` limit excluding trailing NUL (`108 - 1`).
pub const LINUX_MAX_UNIX_SOCKET_PATH_BYTES: usize = 107;

/// Errors raised by private local IPC setup or operations.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying IO error.
    #[error("IPC IO error: {0}")]
    Io(#[from] io::Error),
    /// No POSIX UDS candidate directory satisfied ownership, `0700`, non-symlink, and `sun_path` budget.
    #[error("no suitable private POSIX UDS directory found (budget {budget}B): {attempts:?}")]
    NoSuitableUnixSocketDir {
        /// Platform `sun_path` byte budget.
        budget: usize,
        /// Per-candidate rejection reasons.
        attempts: Vec<String>,
    },
    /// Invalid record ID for socket/pipe path generation.
    #[error("invalid record id for IPC endpoint: {0}")]
    InvalidRecordId(String),
}

/// Metadata observed when validating a candidate POSIX UDS directory (never `chmod`s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnixDirMeta {
    /// Whether the path is a symbolic link (`lstat`).
    pub is_symlink: bool,
    /// Whether the path is a directory.
    pub is_dir: bool,
    /// Owning user ID.
    pub uid: u32,
    /// Full POSIX mode bits (checked via `mode & 0o777 == 0o700`).
    pub mode: u32,
}

/// Error returned by [`UnixDirProbe`] when inspecting or creating a candidate directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnixDirProbeError {
    /// Directory does not yet exist.
    NotFound,
    /// Network filesystem or permission error warranting fallback to the next candidate.
    FallbackEligible(String),
}

/// Abstraction over POSIX directory inspection/creation enabling deterministic fallback testing on all OSes.
pub trait UnixDirProbe {
    /// Returns metadata for `dir` via non-following `lstat`.
    fn lstat(&self, dir: &Path) -> Result<UnixDirMeta, UnixDirProbeError>;
    /// Creates `dir` (and missing parents) with mode `0o700` without ever calling `chmod` on existing dirs.
    fn create_dir_0700(&self, dir: &Path) -> Result<(), UnixDirProbeError>;
}

/// Real POSIX directory probe verifying existing directories strictly without ever calling `chmod`.
#[cfg(unix)]
pub struct OsUnixDirProbe;

#[cfg(unix)]
impl UnixDirProbe for OsUnixDirProbe {
    fn lstat(&self, dir: &Path) -> Result<UnixDirMeta, UnixDirProbeError> {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(dir) {
            Ok(meta) => Ok(UnixDirMeta {
                is_symlink: meta.file_type().is_symlink(),
                is_dir: meta.file_type().is_dir(),
                uid: meta.uid(),
                mode: meta.mode(),
            }),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Err(UnixDirProbeError::NotFound),
            Err(err) => Err(UnixDirProbeError::FallbackEligible(err.to_string())),
        }
    }

    fn create_dir_0700(&self, dir: &Path) -> Result<(), UnixDirProbeError> {
        use std::os::unix::fs::DirBuilderExt;
        match std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            Ok(()) => Ok(()),
            Err(err) => Err(UnixDirProbeError::FallbackEligible(err.to_string())),
        }
    }
}

/// Resolves a private POSIX UDS path across the 3 ordered candidates:
/// 1. `$LYREL_HOME/terminal-worker/sock`
/// 2. `$TMPDIR/lyrel-<uid>`
/// 3. `/tmp/lyrel-<uid>`
///
/// Strictly verifies non-symlink + directory + `uid` + `0700` (NEVER calls `chmod`).
pub fn resolve_unix_worker_socket_path(
    home: &Path,
    tmpdir: Option<&Path>,
    uid: u32,
    socket_file_name: &str,
    max_bytes: usize,
    probe: &dyn UnixDirProbe,
) -> Result<(PathBuf, PathBuf), IpcError> {
    let mut candidates = Vec::with_capacity(3);
    candidates.push(home.join("terminal-worker").join("sock"));
    if let Some(tmp) = tmpdir {
        let trimmed = tmp.to_string_lossy();
        let trimmed = trimmed.trim_end_matches('/');
        if !trimmed.is_empty() {
            candidates.push(PathBuf::from(format!("{trimmed}/lyrel-{uid}")));
        }
    }
    let tmp_fallback = PathBuf::from(format!("/tmp/lyrel-{uid}"));
    if !candidates.contains(&tmp_fallback) {
        candidates.push(tmp_fallback);
    }

    let mut attempts = Vec::new();
    for dir in candidates {
        let socket_path = dir.join(socket_file_name);
        let len = socket_path.to_string_lossy().len();
        if len > max_bytes {
            attempts.push(format!(
                "{}: path length {len} exceeds budget {max_bytes}",
                socket_path.display()
            ));
            continue;
        }

        let meta = match probe.lstat(&dir) {
            Ok(meta) => meta,
            Err(UnixDirProbeError::NotFound) => {
                if let Err(UnixDirProbeError::FallbackEligible(reason)) =
                    probe.create_dir_0700(&dir)
                {
                    attempts.push(format!("{}: create failed ({reason})", dir.display()));
                    continue;
                }
                match probe.lstat(&dir) {
                    Ok(m) => m,
                    Err(e) => {
                        attempts.push(format!(
                            "{}: post-create lstat failed ({e:?})",
                            dir.display()
                        ));
                        continue;
                    }
                }
            }
            Err(UnixDirProbeError::FallbackEligible(reason)) => {
                attempts.push(format!("{}: lstat failed ({reason})", dir.display()));
                continue;
            }
        };

        if meta.is_symlink {
            attempts.push(format!("{}: rejected symlink", dir.display()));
            continue;
        }
        if !meta.is_dir {
            attempts.push(format!("{}: not a directory", dir.display()));
            continue;
        }
        if meta.uid != uid {
            attempts.push(format!(
                "{}: owner uid {} != expected {uid}",
                dir.display(),
                meta.uid
            ));
            continue;
        }
        if (meta.mode & 0o777) != 0o700 {
            attempts.push(format!(
                "{}: mode {:04o} != 0700 (never chmod)",
                dir.display(),
                meta.mode & 0o777
            ));
            continue;
        }

        return Ok((dir, socket_path));
    }

    Err(IpcError::NoSuitableUnixSocketDir {
        budget: max_bytes,
        attempts,
    })
}

/// Computes the canonical 16-hex-char SHA-256 prefix of `home`.
pub fn short_home_hash(home: &Path) -> String {
    let canonical = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Formats the deterministic Windows Named Pipe path for a worker:
/// `\\.\pipe\lyrel-tw-<sha256(resolvedHome)[:16]>-<workerPid>-<recordId>`.
pub fn windows_worker_pipe_name(
    home: &Path,
    worker_pid: u32,
    record_id: &str,
) -> Result<String, IpcError> {
    if record_id.is_empty()
        || !record_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(IpcError::InvalidRecordId(record_id.to_owned()));
    }
    let hash = short_home_hash(home);
    Ok(format!(
        r"\\.\pipe\lyrel-tw-{hash}-{worker_pid}-{record_id}"
    ))
}

/// Platform `sockaddr_un.sun_path` byte budget excluding trailing NUL.
pub const fn platform_unix_socket_max_bytes() -> usize {
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    ))]
    {
        MACOS_MAX_UNIX_SOCKET_PATH_BYTES
    }
    #[cfg(not(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES
    }
}

/// Full-duplex private local IPC stream supporting concurrent read/write threads and read timeouts.
pub struct IpcStream {
    inner: PlatformStream,
}

impl IpcStream {
    /// Clones the underlying handle so reader and writer threads can run concurrently.
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.try_clone()?,
        })
    }

    /// Sets the read timeout on this stream (`None` disables read timeout).
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(timeout)
    }

    /// Cancels in-flight IO and disconnects the peer immediately (used for backpressure drops).
    pub fn shutdown(&self) {
        self.inner.shutdown();
    }
}

impl Read for IpcStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for IpcStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

/// Connects to an existing private local IPC endpoint with bounded retry timeout.
pub fn connect_ipc(endpoint: &str, timeout: Duration) -> Result<IpcStream, IpcError> {
    let inner = connect_platform(endpoint, timeout)?;
    Ok(IpcStream { inner })
}

/// Private local IPC listener bound for a worker or launcher ready pipe.
pub struct IpcListener {
    endpoint: String,
    closed: AtomicBool,
    inner: PlatformListener,
}

impl IpcListener {
    /// Binds the worker's primary private IPC endpoint for `(home, worker_pid, record_id)`.
    pub fn bind_for_worker(
        home: &Path,
        worker_pid: u32,
        record_id: &str,
    ) -> Result<Self, IpcError> {
        let (endpoint, inner) = bind_worker_platform(home, worker_pid, record_id)?;
        Ok(Self {
            endpoint,
            closed: AtomicBool::new(false),
            inner,
        })
    }

    /// Binds an ephemeral private local IPC endpoint (used for the launcher ready pipe).
    pub fn bind_ephemeral(tag: &str) -> Result<Self, IpcError> {
        let (endpoint, inner) = bind_ephemeral_platform(tag)?;
        Ok(Self {
            endpoint,
            closed: AtomicBool::new(false),
            inner,
        })
    }

    /// Returns the bound endpoint string (UDS path or Windows Named Pipe path).
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Returns whether [`IpcListener::close`] has been called.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Accepts the next inbound connection.
    pub fn accept(&self) -> Result<IpcStream, IpcError> {
        Ok(IpcStream {
            inner: self.inner.accept()?,
        })
    }

    /// Marks the listener closed and wakes any blocked `accept()` call.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        let _ = connect_platform(&self.endpoint, Duration::from_millis(150));
    }

    /// Queries the live Windows Named Pipe kernel DACL SDDL string for security verification.
    #[cfg(windows)]
    pub fn verify_owner_only_security(&self) -> io::Result<String> {
        self.inner.query_dacl_sddl()
    }
}

impl Drop for IpcListener {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.endpoint);
        }
    }
}

// ── POSIX Unix Domain Socket backend ────────────────────────────────────────

#[cfg(unix)]
struct PlatformListener {
    listener: std::os::unix::net::UnixListener,
}

#[cfg(unix)]
struct PlatformStream {
    stream: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl PlatformStream {
    fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            stream: self.stream.try_clone()?,
        })
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.stream.set_read_timeout(timeout)
    }

    fn shutdown(&self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

#[cfg(unix)]
impl Read for PlatformStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.stream.read(buf)
    }
}

#[cfg(unix)]
impl Write for PlatformStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

#[cfg(unix)]
impl PlatformListener {
    fn accept(&self) -> io::Result<PlatformStream> {
        let (stream, _) = self.listener.accept()?;
        Ok(PlatformStream { stream })
    }
}

#[cfg(unix)]
fn bind_worker_platform(
    home: &Path,
    worker_pid: u32,
    record_id: &str,
) -> Result<(String, PlatformListener), IpcError> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    if record_id.is_empty()
        || !record_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(IpcError::InvalidRecordId(record_id.to_owned()));
    }
    let uid = unsafe { libc::geteuid() };
    let tmpdir = std::env::temp_dir();
    let short_rec = &record_id[..record_id.len().min(12)];
    let file_name = format!("tw-{worker_pid}-{short_rec}.sock");
    let (_dir, sock_path) = resolve_unix_worker_socket_path(
        home,
        Some(&tmpdir),
        uid,
        &file_name,
        platform_unix_socket_max_bytes(),
        &OsUnixDirProbe,
    )?;
    if sock_path.exists() {
        let _ = std::fs::remove_file(&sock_path);
    }
    let listener = UnixListener::bind(&sock_path)?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    Ok((
        sock_path.to_string_lossy().into_owned(),
        PlatformListener { listener },
    ))
}

#[cfg(unix)]
fn bind_ephemeral_platform(tag: &str) -> Result<(String, PlatformListener), IpcError> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use uuid::Uuid;

    let uid = unsafe { libc::geteuid() };
    let dir = PathBuf::from(format!("/tmp/lyrel-{uid}"));
    let probe = OsUnixDirProbe;
    match probe.lstat(&dir) {
        Ok(meta) => {
            if meta.is_symlink || !meta.is_dir || meta.uid != uid || (meta.mode & 0o777) != 0o700 {
                return Err(IpcError::NoSuitableUnixSocketDir {
                    budget: platform_unix_socket_max_bytes(),
                    attempts: vec![format!("{} failed ownership/0700 check", dir.display())],
                });
            }
        }
        Err(UnixDirProbeError::NotFound) => {
            probe
                .create_dir_0700(&dir)
                .map_err(|e| IpcError::Io(io::Error::other(format!("{e:?}"))))?;
        }
        Err(UnixDirProbeError::FallbackEligible(msg)) => {
            return Err(IpcError::Io(io::Error::other(msg)));
        }
    }
    let id = &Uuid::new_v4().simple().to_string()[..12];
    let sock_path = dir.join(format!("{tag}-{id}.sock"));
    let listener = UnixListener::bind(&sock_path)?;
    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600))?;
    Ok((
        sock_path.to_string_lossy().into_owned(),
        PlatformListener { listener },
    ))
}

#[cfg(unix)]
fn connect_platform(endpoint: &str, timeout: Duration) -> io::Result<PlatformStream> {
    use std::os::unix::net::UnixStream;
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match UnixStream::connect(endpoint) {
            Ok(stream) => return Ok(PlatformStream { stream }),
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(err) => return Err(err),
        }
    }
}

// ── Windows owner-only DACL Named Pipe backend (full-duplex overlapped IO) ──

#[cfg(windows)]
mod win_pipe {
    use std::ffi::OsStr;
    use std::io::{self, Read, Write};
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use uuid::Uuid;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ,
        GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
        OPEN_EXISTING, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};

    use crate::win_security::{
        owner_only_security_descriptor, query_handle_dacl_sddl, to_wide_nul,
    };

    const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
    const PIPE_MAX_INSTANCES: u32 = 64;

    struct RawHandle {
        handle: HANDLE,
        disconnect_on_drop: bool,
    }

    // SAFETY: Win32 overlapped pipe handles are safe to share across threads for
    // independent concurrent ReadFile and WriteFile operations with distinct OVERLAPPED structs.
    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    impl Drop for RawHandle {
        fn drop(&mut self) {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                // SAFETY: Owned Win32 pipe handle.
                unsafe {
                    if self.disconnect_on_drop {
                        DisconnectNamedPipe(self.handle);
                    }
                    CloseHandle(self.handle);
                }
            }
        }
    }

    struct EventGuard(HANDLE);

    impl EventGuard {
        fn new() -> io::Result<Self> {
            // SAFETY: Manual-reset, initially nonsignaled anonymous event.
            let h = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(h))
        }
    }

    impl Drop for EventGuard {
        fn drop(&mut self) {
            // SAFETY: Owned event handle.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub struct PlatformStream {
        inner: Arc<RawHandle>,
        read_timeout_ms: Arc<AtomicU64>,
    }

    impl PlatformStream {
        pub fn try_clone(&self) -> io::Result<Self> {
            Ok(Self {
                inner: Arc::clone(&self.inner),
                read_timeout_ms: Arc::clone(&self.read_timeout_ms),
            })
        }

        pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
            let ms = match timeout {
                None => u64::MAX,
                Some(d) => d.as_millis().min((u32::MAX - 1) as u128) as u64,
            };
            self.read_timeout_ms.store(ms, Ordering::Release);
            Ok(())
        }

        pub fn shutdown(&self) {
            if !self.inner.handle.is_null() && self.inner.handle != INVALID_HANDLE_VALUE {
                // SAFETY: `Arc<RawHandle>` keeps the pipe handle valid for the duration of this call.
                unsafe {
                    CancelIoEx(self.inner.handle, ptr::null());
                    if self.inner.disconnect_on_drop {
                        DisconnectNamedPipe(self.inner.handle);
                    }
                }
            }
        }
    }

    impl Read for PlatformStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let ev = EventGuard::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = ev.0;
            let mut bytes_read: u32 = 0;

            // SAFETY: `self.inner.handle` was opened with `FILE_FLAG_OVERLAPPED`, `buf` stays
            // live until the IO completes or is cancelled below.
            let ok = unsafe {
                ReadFile(
                    self.inner.handle,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut bytes_read,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(bytes_read as usize);
            }
            let err = io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0);
            if code == 109 {
                // ERROR_BROKEN_PIPE => EOF.
                return Ok(0);
            }
            if code != ERROR_IO_PENDING as i32 {
                return Err(err);
            }

            let timeout_raw = self.read_timeout_ms.load(Ordering::Acquire);
            let wait_ms = if timeout_raw == u64::MAX {
                INFINITE
            } else {
                timeout_raw as u32
            };
            let wait_rc = unsafe { WaitForSingleObject(ev.0, wait_ms) };
            if wait_rc == WAIT_TIMEOUT {
                // Cancel pending IO and wait for cancellation to complete before dropping `buf`/`overlapped`.
                unsafe {
                    CancelIoEx(self.inner.handle, &overlapped);
                    let mut ignored = 0u32;
                    GetOverlappedResult(self.inner.handle, &overlapped, &mut ignored, 1);
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "named pipe read timed out",
                ));
            }
            if wait_rc != WAIT_OBJECT_0 {
                unsafe {
                    CancelIoEx(self.inner.handle, &overlapped);
                    let mut ignored = 0u32;
                    GetOverlappedResult(self.inner.handle, &overlapped, &mut ignored, 1);
                }
                return Err(io::Error::last_os_error());
            }

            let res_ok =
                unsafe { GetOverlappedResult(self.inner.handle, &overlapped, &mut bytes_read, 0) };
            if res_ok == 0 {
                let res_err = io::Error::last_os_error();
                if res_err.raw_os_error() == Some(109) {
                    return Ok(0);
                }
                return Err(res_err);
            }
            Ok(bytes_read as usize)
        }
    }

    impl Write for PlatformStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let ev = EventGuard::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = ev.0;
            let mut written: u32 = 0;

            // SAFETY: `self.inner.handle` is overlapped duplex; `buf` and `overlapped` live until completion.
            let ok = unsafe {
                WriteFile(
                    self.inner.handle,
                    buf.as_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    &mut overlapped,
                )
            };
            if ok != 0 {
                return Ok(written as usize);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(err);
            }
            let res_ok =
                unsafe { GetOverlappedResult(self.inner.handle, &overlapped, &mut written, 1) };
            if res_ok == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(written as usize)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub struct PlatformListener {
        endpoint_wide: Vec<u16>,
        next_instance: Mutex<Option<RawHandle>>,
    }

    impl PlatformListener {
        pub fn bind_exact(endpoint: &str) -> io::Result<Self> {
            let endpoint_wide = to_wide_nul(OsStr::new(endpoint));
            let first = create_pipe_instance(&endpoint_wide, true)?;
            Ok(Self {
                endpoint_wide,
                next_instance: Mutex::new(Some(first)),
            })
        }

        pub fn bind_ephemeral(tag: &str) -> io::Result<(String, Self)> {
            let safe_tag: String = tag
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect();
            let id = Uuid::new_v4().simple();
            let endpoint = format!(r"\\.\pipe\lyrel-{safe_tag}-{id}");
            let listener = Self::bind_exact(&endpoint)?;
            Ok((endpoint, listener))
        }

        pub fn query_dacl_sddl(&self) -> io::Result<String> {
            let guard = self
                .next_instance
                .lock()
                .map_err(|_| io::Error::other("pipe listener mutex poisoned"))?;
            let instance = guard.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "pipe instance unavailable")
            })?;
            // SAFETY: Live server-side pipe handle held under mutex.
            unsafe { query_handle_dacl_sddl(instance.handle) }
        }

        pub fn accept(&self) -> io::Result<PlatformStream> {
            let current = {
                let mut guard = self
                    .next_instance
                    .lock()
                    .map_err(|_| io::Error::other("pipe listener mutex poisoned"))?;
                let taken = guard
                    .take()
                    .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "pipe closed"))?;
                let replacement = create_pipe_instance(&self.endpoint_wide, false)?;
                *guard = Some(replacement);
                taken
            };

            let ev = EventGuard::new()?;
            let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
            overlapped.hEvent = ev.0;
            // SAFETY: Overlapped server-side pipe instance.
            let ok = unsafe { ConnectNamedPipe(current.handle, &mut overlapped) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                let code = err.raw_os_error().unwrap_or(0);
                if code == ERROR_PIPE_CONNECTED as i32 {
                    // Client connected before ConnectNamedPipe ran.
                } else if code == ERROR_IO_PENDING as i32 {
                    let mut ignored = 0u32;
                    let res_ok = unsafe {
                        GetOverlappedResult(current.handle, &overlapped, &mut ignored, 1)
                    };
                    if res_ok == 0 {
                        let res_err = io::Error::last_os_error();
                        if res_err.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                            return Err(res_err);
                        }
                    }
                } else {
                    return Err(err);
                }
            }
            Ok(PlatformStream {
                inner: Arc::new(current),
                read_timeout_ms: Arc::new(AtomicU64::new(u64::MAX)),
            })
        }
    }

    fn create_pipe_instance(endpoint_wide: &[u16], first: bool) -> io::Result<RawHandle> {
        let (sd, _sddl) = owner_only_security_descriptor()?;
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.as_raw(),
            bInheritHandle: 0,
        };
        let mut open_mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        // SAFETY: Valid UTF-16 pipe name and owner-only security descriptor.
        let handle = unsafe {
            CreateNamedPipeW(
                endpoint_wide.as_ptr(),
                open_mode,
                pipe_mode,
                PIPE_MAX_INSTANCES,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        Ok(RawHandle {
            handle,
            disconnect_on_drop: true,
        })
    }

    pub fn connect_platform(endpoint: &str, timeout: Duration) -> io::Result<PlatformStream> {
        let wide = to_wide_nul(OsStr::new(endpoint));
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: Opens existing local Named Pipe in overlapped full-duplex mode.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                return Ok(PlatformStream {
                    inner: Arc::new(RawHandle {
                        handle,
                        disconnect_on_drop: false,
                    }),
                    read_timeout_ms: Arc::new(AtomicU64::new(u64::MAX)),
                });
            }
            let err = io::Error::last_os_error();
            let code = err.raw_os_error().unwrap_or(0);
            if Instant::now() >= deadline {
                return Err(err);
            }
            if code == ERROR_PIPE_BUSY as i32 {
                let remain_ms = deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .clamp(1, 100) as u32;
                unsafe {
                    WaitNamedPipeW(wide.as_ptr(), remain_ms);
                }
            } else if code == 2 {
                std::thread::sleep(Duration::from_millis(15));
            } else {
                return Err(err);
            }
        }
    }
}

#[cfg(windows)]
use win_pipe::{PlatformListener, PlatformStream, connect_platform};

#[cfg(windows)]
fn bind_worker_platform(
    home: &Path,
    worker_pid: u32,
    record_id: &str,
) -> Result<(String, PlatformListener), IpcError> {
    let endpoint = windows_worker_pipe_name(home, worker_pid, record_id)?;
    let listener = PlatformListener::bind_exact(&endpoint)?;
    Ok((endpoint, listener))
}

#[cfg(windows)]
fn bind_ephemeral_platform(tag: &str) -> Result<(String, PlatformListener), IpcError> {
    Ok(PlatformListener::bind_ephemeral(tag)?)
}
