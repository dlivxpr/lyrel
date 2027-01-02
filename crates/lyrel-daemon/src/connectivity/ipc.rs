//! Private local IPC (POSIX `0700`/`0600` UDS; Windows owner-only DACL Named Pipe) and control frames.

#[cfg(unix)]
use std::io::Read;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
#[cfg(unix)]
use uuid::Uuid;

/// Control commands accepted by the supervisor's private owner IPC endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    /// Query supervisor/worker runtime status.
    Status,
    /// Authenticate a trusted local Owner IPC caller directly with full `owner` grants.
    OwnerAuth,
    /// Gracefully restart the worker while keeping the supervisor lock alive.
    Reload {
        /// Optional audit reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        /// Whether detached terminal workers must survive the reload.
        #[serde(default)]
        keep_terminals: bool,
    },
    /// Gracefully stop the worker and supervisor.
    Stop {
        /// Whether detached terminal workers should remain running.
        #[serde(default)]
        keep_terminals: bool,
        /// Optional audit reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Replace a `desktopManaged: true` supervisor cleanly; refuses external attach-only daemons.
    ReplaceDesktopManaged {
        /// Force replacement if graceful stop stalls.
        #[serde(default)]
        force: bool,
        /// Whether detached terminal workers should remain running.
        #[serde(default)]
        keep_terminals: bool,
        /// Optional audit reason.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
}

/// Responses returned by the supervisor's private owner IPC endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    /// Command accepted or completed.
    Ok {
        /// Status summary (`"running"`, `"reloaded"`, `"stopping"`, `"replacing"`).
        status: String,
        /// Active worker PID when running.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        worker_pid: Option<u32>,
        /// Active TCP/WS listen address when bound.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        listen: Option<String>,
        /// Persisted daemon server ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_id: Option<String>,
        /// Whether this supervisor is desktop-managed.
        desktop_managed: bool,
        /// Echoed `keep_terminals` intent for stop/reload/replace operations.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keep_terminals: Option<bool>,
        /// Total completed hot worker reloads since supervisor start.
        reload_count: u64,
    },
    /// Local Owner IPC caller granted direct `owner` permissions (no network challenge).
    OwnerAuthorized {
        /// Always `"owner"` for private local owner IPC callers.
        account_id: String,
        /// Explicit additive permissions granted to the owner account.
        permissions: Vec<lyrel_protocol::envelope::DaemonPermission>,
        /// Persisted daemon server ID.
        server_id: String,
        /// Active TCP/WS listen address (`host:port`).
        listen: String,
    },
    /// Command rejected or failed.
    Error {
        /// Stable machine-readable error code.
        code: String,
        /// Human-readable error message.
        message: String,
    },
}

/// Lifecycle frames sent from Worker to Supervisor over the internal IPC channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerToSupervisor {
    /// Worker finished startup and bound its TCP and owner endpoints.
    Ready {
        /// Worker OS PID.
        worker_pid: u32,
        /// Bound TCP listen address (`host:port`).
        listen: String,
        /// Persisted daemon server ID.
        server_id: String,
        /// Worker owner IPC endpoint.
        owner_endpoint: String,
    },
    /// Worker failed startup fatally (e.g. `DatabaseSchemaTooNewError`).
    Fatal {
        /// Stable error code when available.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// Error details.
        reason: String,
    },
}

/// Lifecycle frames sent from Supervisor to Worker over the internal IPC channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SupervisorToWorker {
    /// Periodic liveness heartbeat from the supervisor.
    Heartbeat,
    /// Graceful shutdown request preserving or closing detached terminals.
    GracefulShutdown {
        /// Audit reason.
        reason: String,
        /// Whether detached terminal workers must survive.
        keep_terminals: bool,
    },
}

/// Errors produced by private local IPC endpoints.
#[derive(Debug, Error)]
pub enum IpcError {
    /// Underlying OS/IO error.
    #[error("local IPC IO error: {0}")]
    Io(#[from] io::Error),
    /// Path resolution error (e.g. Unix `sun_path` budget exceeded).
    #[error("local IPC path error: {0}")]
    Path(#[from] crate::paths::PathError),
    /// JSON framing error.
    #[error("local IPC JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Peer closed the stream before sending a frame.
    #[error("local IPC stream closed unexpectedly")]
    Closed,
}

/// Bidirectional newline-delimited JSON stream over a private local IPC endpoint.
pub struct IpcStream {
    reader: BufReader<PlatformStream>,
    writer: PlatformStream,
}

impl IpcStream {
    fn from_raw(stream: PlatformStream) -> io::Result<Self> {
        let reader_stream = stream.try_clone()?;
        Ok(Self {
            reader: BufReader::new(reader_stream),
            writer: stream,
        })
    }

    /// Writes one newline-delimited JSON frame and flushes it.
    pub fn write_json<T: Serialize>(&mut self, value: &T) -> Result<(), IpcError> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        self.writer.write_all(&line)?;
        self.writer.flush()?;
        Ok(())
    }

    /// Reads one newline-delimited JSON frame.
    pub fn read_json<T: for<'de> Deserialize<'de>>(&mut self) -> Result<T, IpcError> {
        let mut line = String::new();
        let n = self.reader.read_line(&mut line)?;
        if n == 0 {
            return Err(IpcError::Closed);
        }
        Ok(serde_json::from_str(line.trim_end())?)
    }

    /// Reads one JSON frame if available before `timeout`, returning `Ok(None)` on timeout.
    ///
    /// Keeps the underlying writer usable immediately after timeout (no blocked `ReadFile`
    /// competing with synchronous `WriteFile` on Windows Named Pipes).
    pub fn read_json_timeout<T: for<'de> Deserialize<'de>>(
        &mut self,
        timeout: Duration,
    ) -> Result<Option<T>, IpcError> {
        if !self.reader.buffer().is_empty() || self.reader.get_ref().has_pending_input(timeout)? {
            self.read_json().map(Some)
        } else {
            Ok(None)
        }
    }

    /// Sends a single JSON frame and waits for one JSON reply.
    pub fn request_json<Req: Serialize, Resp: for<'de> Deserialize<'de>>(
        &mut self,
        req: &Req,
    ) -> Result<Resp, IpcError> {
        self.write_json(req)?;
        self.read_json()
    }
}

/// Connects to an existing private local IPC endpoint with a bounded retry timeout.
pub fn connect_ipc(endpoint: &str, timeout: Duration) -> Result<IpcStream, IpcError> {
    let stream = connect_platform(endpoint, timeout)?;
    Ok(IpcStream::from_raw(stream)?)
}

/// Sends a [`ControlRequest`] to a supervisor control endpoint and returns its [`ControlResponse`].
pub fn send_control_request(
    endpoint: &str,
    req: &ControlRequest,
    timeout: Duration,
) -> Result<ControlResponse, IpcError> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let remain = deadline.saturating_duration_since(std::time::Instant::now());
        let mut stream = connect_ipc(endpoint, remain.max(Duration::from_millis(1)))?;
        match stream.request_json(req) {
            Ok(resp) => return Ok(resp),
            #[cfg(windows)]
            Err(IpcError::Io(ref e))
                if e.raw_os_error() == Some(233) && std::time::Instant::now() < deadline =>
            {
                // Transient Windows Named Pipe disconnect during listener handoff.
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Private local IPC listener secured to the current OS user.
pub struct IpcListener {
    endpoint: String,
    closed: AtomicBool,
    inner: PlatformListener,
}

impl IpcListener {
    /// Binds a fresh private IPC endpoint scoped to `home` and `tag`.
    pub fn bind(home: &Path, tag: &str) -> Result<Self, IpcError> {
        let (endpoint, inner) = bind_platform(home, tag)?;
        Ok(Self {
            endpoint,
            closed: AtomicBool::new(false),
            inner,
        })
    }

    /// Returns the endpoint string (Unix socket path or Windows Named Pipe path).
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Returns whether [`IpcListener::close`] has been called.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Accepts the next inbound local IPC connection.
    pub fn accept(&self) -> Result<IpcStream, IpcError> {
        let stream = self.inner.accept()?;
        Ok(IpcStream::from_raw(stream)?)
    }

    /// Marks the listener closed and wakes any blocked `accept()` call.
    pub fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // Wake blocked accept with a fast self-connection.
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

    fn has_pending_input(&self, timeout: Duration) -> io::Result<bool> {
        use std::os::unix::io::AsRawFd;
        let timeout_ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        let mut pfd = libc::pollfd {
            fd: self.stream.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a valid single `pollfd` describing our open Unix stream fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(err);
        }
        Ok(rc > 0)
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
fn bind_platform(home: &Path, tag: &str) -> Result<(String, PlatformListener), IpcError> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;

    let uid = unsafe { libc::geteuid() };
    let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
    let tmp = std::env::temp_dir();
    let resolved = crate::paths::resolve_unix_owner_socket_path(
        home,
        xdg.as_deref(),
        &tmp,
        uid,
        crate::paths::platform_unix_socket_max_bytes(),
    )?;
    crate::atomic_fs::ensure_private_dir(&resolved.directory)?;

    let hash = crate::paths::short_home_hash(home);
    let unique = &Uuid::new_v4().simple().to_string()[..8];
    let file_name = format!("{tag}-{hash}-{unique}.sock");
    let socket_path = resolved.directory.join(file_name);
    let endpoint = socket_path.to_string_lossy().into_owned();
    let max_bytes = crate::paths::platform_unix_socket_max_bytes();
    let endpoint = if endpoint.len() <= max_bytes {
        endpoint
    } else {
        let short_dir = format!("/tmp/lyrel-{uid}");
        crate::atomic_fs::ensure_private_dir(Path::new(&short_dir))?;
        let candidate = format!("{short_dir}/{tag}-{unique}.sock");
        if candidate.len() > max_bytes {
            return Err(IpcError::Path(crate::paths::PathError::SocketPathTooLong {
                len: candidate.len(),
                budget: max_bytes,
                path: candidate,
            }));
        }
        candidate
    };

    let sock_path_obj = Path::new(&endpoint);
    if sock_path_obj.exists() {
        let _ = std::fs::remove_file(sock_path_obj);
    }

    let listener = UnixListener::bind(sock_path_obj)?;
    std::fs::set_permissions(sock_path_obj, std::fs::Permissions::from_mode(0o600))?;
    Ok((endpoint, PlatformListener { listener }))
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

// ── Windows owner-only DACL Named Pipe backend ──────────────────────────────

#[cfg(windows)]
mod win_pipe {
    use std::ffi::OsStr;
    use std::io::{self, Read, Write};
    use std::ptr;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use uuid::Uuid;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe, WaitNamedPipeW,
    };

    use crate::win_security::{
        owner_only_security_descriptor, query_handle_dacl_sddl, to_wide_nul,
    };

    const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
    const PIPE_MAX_INSTANCES: u32 = 64;

    struct RawHandle {
        handle: HANDLE,
        disconnect_on_drop: bool,
    }

    // SAFETY: Win32 pipe handles are kernel objects safe to send/share across threads
    // (we synchronize access via `Arc<RawHandle>` and synchronous I/O).
    unsafe impl Send for RawHandle {}
    unsafe impl Sync for RawHandle {}

    impl Drop for RawHandle {
        fn drop(&mut self) {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                // SAFETY: Owned handle opened by `CreateNamedPipeW` or `CreateFileW`.
                unsafe {
                    if self.disconnect_on_drop {
                        DisconnectNamedPipe(self.handle);
                    }
                    CloseHandle(self.handle);
                }
            }
        }
    }

    pub struct PlatformStream {
        inner: Arc<RawHandle>,
    }

    impl PlatformStream {
        pub fn try_clone(&self) -> io::Result<Self> {
            Ok(Self {
                inner: Arc::clone(&self.inner),
            })
        }

        pub fn has_pending_input(&self, timeout: Duration) -> io::Result<bool> {
            let deadline = Instant::now() + timeout;
            loop {
                let mut avail: u32 = 0;
                // SAFETY: `self.inner.handle` is a valid duplex pipe handle; `PeekNamedPipe`
                // never blocks competing synchronous `WriteFile` calls.
                let ok = unsafe {
                    PeekNamedPipe(
                        self.inner.handle,
                        ptr::null_mut(),
                        0,
                        ptr::null_mut(),
                        &mut avail,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let err = io::Error::last_os_error();
                    // ERROR_BROKEN_PIPE (109) means EOF is ready to be observed by read_json().
                    if err.raw_os_error() == Some(109) {
                        return Ok(true);
                    }
                    return Err(err);
                }
                if avail > 0 {
                    return Ok(true);
                }
                if Instant::now() >= deadline {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    impl Read for PlatformStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut bytes_read: u32 = 0;
            // SAFETY: `self.inner.handle` is a valid duplex pipe handle and `buf` is writable.
            let ok = unsafe {
                ReadFile(
                    self.inner.handle,
                    buf.as_mut_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut bytes_read,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = io::Error::last_os_error();
                // ERROR_BROKEN_PIPE (109) means EOF from peer.
                if err.raw_os_error() == Some(109) {
                    return Ok(0);
                }
                return Err(err);
            }
            Ok(bytes_read as usize)
        }
    }

    impl Write for PlatformStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let mut written: u32 = 0;
            // SAFETY: `self.inner.handle` is a valid duplex pipe handle and `buf` is readable.
            let ok = unsafe {
                WriteFile(
                    self.inner.handle,
                    buf.as_ptr(),
                    buf.len().min(u32::MAX as usize) as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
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
        pub fn bind(tag: &str) -> io::Result<(String, Self)> {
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
            let endpoint_wide = to_wide_nul(OsStr::new(&endpoint));
            let first = create_pipe_instance(&endpoint_wide, true)?;
            Ok((
                endpoint,
                Self {
                    endpoint_wide,
                    next_instance: Mutex::new(Some(first)),
                },
            ))
        }

        pub fn query_dacl_sddl(&self) -> io::Result<String> {
            let guard = self
                .next_instance
                .lock()
                .map_err(|_| io::Error::other("pipe listener mutex poisoned"))?;
            let instance = guard.as_ref().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotConnected, "pipe instance unavailable")
            })?;
            // SAFETY: `instance.handle` is a live server Named Pipe handle held under the mutex.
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
                // Pre-create next instance before blocking so sequential clients never see ENOENT.
                let replacement = create_pipe_instance(&self.endpoint_wide, false)?;
                *guard = Some(replacement);
                taken
            };

            // SAFETY: `current.handle` is a valid server-side Named Pipe instance.
            let ok = unsafe { ConnectNamedPipe(current.handle, ptr::null_mut()) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32) {
                    return Err(err);
                }
            }
            Ok(PlatformStream {
                inner: Arc::new(current),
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
        let open_mode = if first {
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
        } else {
            PIPE_ACCESS_DUPLEX
        };
        let pipe_mode =
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        // SAFETY: `endpoint_wide` is NUL-terminated UTF-16 and `sa` points to a valid owned SD.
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
            // SAFETY: Opens existing local Named Pipe with read/write access and no handle inheritance.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                return Ok(PlatformStream {
                    inner: Arc::new(RawHandle {
                        handle,
                        disconnect_on_drop: false,
                    }),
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
                // SAFETY: Waits briefly for a busy server pipe instance to free up.
                unsafe {
                    WaitNamedPipeW(wide.as_ptr(), remain_ms);
                }
            } else if code == 2 /* ERROR_FILE_NOT_FOUND */
                || code == 233
            /* ERROR_PIPE_NOT_CONNECTED */
            {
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
fn bind_platform(_home: &Path, tag: &str) -> Result<(String, PlatformListener), IpcError> {
    Ok(PlatformListener::bind(tag)?)
}
