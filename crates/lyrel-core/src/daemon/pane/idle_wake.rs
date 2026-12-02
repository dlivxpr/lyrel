//! Cross-platform shared wake mechanism for idle pane reclamation (#568).
//!
//! When a pane produces no output for `idle_reclaim_timeout()`, its dedicated
//! `lyrel-daemon-pane-reader` thread parks its stream here and exits:
//! - Windows x86_64 ConPTY: single shared IOCP (`lyrel-idle-wake-iocp`)
//! - Unix PTY: single shared `poll(2)` watcher (`lyrel-idle-wake`)
//! - Native SSH: zero-thread Tokio task on `SshManager::global()`'s runtime

use std::io::{self, Read};
use std::time::Duration;

/// Default idle duration before a pane releases its dedicated reader thread
/// and reclaimable terminal state. Overridable via `LYREL_IDLE_RECLAIM_MS`
/// (in milliseconds; `0` disables idle reclamation).
const DEFAULT_IDLE_RECLAIM_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn idle_reclaim_timeout() -> Option<Duration> {
    match std::env::var("LYREL_IDLE_RECLAIM_MS") {
        Ok(raw) => match raw.trim().parse::<u64>() {
            Ok(0) => None,
            Ok(ms) => Some(Duration::from_millis(ms.max(10))),
            Err(_) => Some(DEFAULT_IDLE_RECLAIM_TIMEOUT),
        },
        Err(_) => Some(DEFAULT_IDLE_RECLAIM_TIMEOUT),
    }
}

pub(crate) enum ReadOrIdle {
    Bytes(usize),
    Eof,
    Idle,
}

/// The readable byte stream owned by a pane's reader session.
pub(crate) enum PaneStream {
    #[cfg(windows)]
    WinConPty(super::lifecycle::win_conpty::WinOverlappedPipeReader),
    #[cfg(unix)]
    UnixPty {
        reader: Box<dyn Read + Send>,
        fd: std::os::fd::RawFd,
    },
    Ssh(crate::daemon::ssh::session::SshReader),
    /// Fallback for synthetic/test readers that don't expose an OS wait handle.
    #[cfg_attr(not(test), allow(dead_code))]
    Generic(Box<dyn Read + Send>),
}

impl PaneStream {
    pub(crate) fn can_idle_reclaim(&self) -> bool {
        match self {
            #[cfg(windows)]
            Self::WinConPty(_) => true,
            #[cfg(unix)]
            Self::UnixPty { .. } => true,
            Self::Ssh(_) => true,
            Self::Generic(_) => false,
        }
    }

    pub(crate) fn read_or_idle(
        &mut self,
        buf: &mut [u8],
        timeout: Option<Duration>,
    ) -> io::Result<ReadOrIdle> {
        match self {
            #[cfg(windows)]
            Self::WinConPty(reader) => reader.read_or_idle(buf, timeout.unwrap_or(Duration::ZERO)),
            #[cfg(unix)]
            Self::UnixPty { reader, fd } => unix_poll_read(reader.as_mut(), *fd, buf, timeout),
            Self::Ssh(reader) => match timeout {
                Some(t) => reader.read_or_idle(buf, t),
                None => match reader.read(buf)? {
                    0 => Ok(ReadOrIdle::Eof),
                    n => Ok(ReadOrIdle::Bytes(n)),
                },
            },
            Self::Generic(reader) => match reader.read(buf)? {
                0 => Ok(ReadOrIdle::Eof),
                n => Ok(ReadOrIdle::Bytes(n)),
            },
        }
    }
}

/// Handle used by `DaemonPane` to manually wake a parked idle pane (on user
/// input, resize, attach, or shutdown).
pub(crate) struct IdleCancelHandle(Box<dyn FnOnce() + Send>);

impl IdleCancelHandle {
    pub(crate) fn cancel(self) {
        (self.0)();
    }
}

/// Park an idle pane's stream on the platform's shared wake mechanism.
///
/// Ownership of `payload` moves into the shared watcher and is handed straight
/// back to `on_wake(payload, stream)` on output, EOF, or manual cancellation.
pub(crate) fn park_idle<T: Send + 'static>(
    pane_id: u64,
    stream: PaneStream,
    payload: T,
    on_wake: impl FnOnce(PaneStream, T) + Send + 'static,
) -> Result<IdleCancelHandle, (PaneStream, T)> {
    match stream {
        #[cfg(windows)]
        PaneStream::WinConPty(reader) => {
            win_iocp::park(pane_id, reader, payload, move |reader, payload| {
                on_wake(PaneStream::WinConPty(reader), payload);
            })
            .map_err(|(reader, payload)| (PaneStream::WinConPty(reader), payload))
        }
        #[cfg(unix)]
        PaneStream::UnixPty { reader, fd } => Ok(unix_poller::park(
            pane_id,
            fd,
            (reader, payload),
            move |(reader, payload)| {
                on_wake(PaneStream::UnixPty { reader, fd }, payload);
            },
        )),
        PaneStream::Ssh(mut reader) => {
            let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
            crate::daemon::ssh::SshManager::global()
                .handle()
                .spawn(async move {
                    tokio::select! {
                        biased;
                        _ = cancel_rx => {}
                        chunk = reader.recv_async() => {
                            match chunk {
                                Some(data) => reader.stash_prefetched(data),
                                None => reader.mark_eof(),
                            }
                        }
                    }
                    on_wake(PaneStream::Ssh(reader), payload);
                });
            Ok(IdleCancelHandle(Box::new(move || {
                let _ = cancel_tx.send(());
            })))
        }
        PaneStream::Generic(reader) => Err((PaneStream::Generic(reader), payload)),
    }
}

#[cfg(windows)]
pub(crate) fn associate_win_conpty_handle(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> io::Result<()> {
    win_iocp::associate(handle)
}

#[cfg(windows)]
mod win_iocp {
    use std::collections::HashMap;
    use std::io;
    use std::ptr::null_mut;
    use std::sync::{Arc, Mutex, OnceLock};

    use windows_sys::Win32::Foundation::{
        ERROR_BROKEN_PIPE, ERROR_HANDLE_EOF, ERROR_IO_PENDING, ERROR_OPERATION_ABORTED, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::ReadFile;
    use windows_sys::Win32::System::IO::{
        CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED,
    };
    use windows_sys::Win32::System::Threading::INFINITE;

    use super::IdleCancelHandle;
    use crate::daemon::pane::lifecycle::win_conpty::WinOverlappedPipeReader;

    const IDLE_PREFETCH_BUF: usize = 4096;

    /// Heap-pinned pending overlapped read. `overlapped` MUST be the first
    /// field (`#[repr(C)]`) so `LPOVERLAPPED` casts cleanly back to this struct.
    #[repr(C)]
    struct PendingRead {
        overlapped: OVERLAPPED,
        pane_id: u64,
        buf: [u8; IDLE_PREFETCH_BUF],
        reader: Option<WinOverlappedPipeReader>,
        on_wake: Option<Box<dyn FnOnce(WinOverlappedPipeReader) + Send>>,
    }

    struct WinIdleIocp {
        port: isize,
        active: Arc<Mutex<HashMap<u64, (isize, usize)>>>,
    }

    impl WinIdleIocp {
        fn global() -> &'static Self {
            static IOCP: OnceLock<WinIdleIocp> = OnceLock::new();
            IOCP.get_or_init(|| {
                let port =
                    unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1) };
                assert!(!port.is_null(), "CreateIoCompletionPort failed");
                let active: Arc<Mutex<HashMap<u64, (isize, usize)>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let worker_active = active.clone();
                let port_val = port as isize;
                std::thread::Builder::new()
                    .name("lyrel-idle-wake-iocp".to_string())
                    .spawn(move || {
                        let port = port_val as HANDLE;
                        loop {
                            let mut transferred: u32 = 0;
                            let mut key: usize = 0;
                            let mut ov_ptr: *mut OVERLAPPED = null_mut();
                            let ok = unsafe {
                                GetQueuedCompletionStatus(
                                    port,
                                    &mut transferred,
                                    &mut key,
                                    &mut ov_ptr,
                                    INFINITE,
                                )
                            };
                            if ov_ptr.is_null() {
                                continue;
                            }
                            let err_code = if ok == 0 {
                                io::Error::last_os_error().raw_os_error().map(|c| c as u32)
                            } else {
                                None
                            };
                            // SAFETY: `ov_ptr` came from `Box::into_raw(Box<PendingRead>)`
                            // with `#[repr(C)]` and `overlapped` at offset 0.
                            let mut pending =
                                unsafe { Box::from_raw(ov_ptr.cast::<PendingRead>()) };
                            worker_active.lock().unwrap().remove(&pending.pane_id);
                            if let (Some(mut reader), Some(on_wake)) =
                                (pending.reader.take(), pending.on_wake.take())
                            {
                                if ok != 0 {
                                    if transferred > 0 {
                                        reader
                                            .stash_prefetched(&pending.buf[..transferred as usize]);
                                    } else {
                                        reader.mark_eof();
                                    }
                                } else if matches!(
                                    err_code,
                                    Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF)
                                ) {
                                    reader.mark_eof();
                                } else if err_code != Some(ERROR_OPERATION_ABORTED) {
                                    reader.mark_eof();
                                }
                                on_wake(reader);
                            }
                        }
                    })
                    .expect("spawn Windows idle wake IOCP thread");
                WinIdleIocp {
                    port: port_val,
                    active,
                }
            })
        }
    }

    pub(super) fn associate(handle: HANDLE) -> io::Result<()> {
        let iocp = WinIdleIocp::global();
        let res = unsafe { CreateIoCompletionPort(handle, iocp.port as HANDLE, 0, 0) };
        if res.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn park<T: Send + 'static>(
        pane_id: u64,
        reader: WinOverlappedPipeReader,
        payload: T,
        on_wake: impl FnOnce(WinOverlappedPipeReader, T) + Send + 'static,
    ) -> Result<IdleCancelHandle, (WinOverlappedPipeReader, T)> {
        let iocp = WinIdleIocp::global();
        let handle = reader.raw_handle();
        let pending = Box::new(PendingRead {
            overlapped: unsafe { std::mem::zeroed() },
            pane_id,
            buf: [0u8; IDLE_PREFETCH_BUF],
            reader: Some(reader),
            on_wake: Some(Box::new(move |r| on_wake(r, payload))),
        });
        let raw_ptr = Box::into_raw(pending);
        let ov_ptr = raw_ptr.cast::<OVERLAPPED>();

        // Register before ReadFile so a concurrent manual cancel can always find it.
        iocp.active
            .lock()
            .unwrap()
            .insert(pane_id, (handle as isize, ov_ptr as usize));

        let ok = unsafe {
            ReadFile(
                handle,
                (*raw_ptr).buf.as_mut_ptr(),
                IDLE_PREFETCH_BUF as u32,
                null_mut(),
                ov_ptr,
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error().raw_os_error().map(|c| c as u32);
            if err != Some(ERROR_IO_PENDING) {
                // ReadFile failed synchronously (e.g. ERROR_BROKEN_PIPE): no
                // completion packet will be posted to IOCP. Reclaim Box and wake now.
                iocp.active.lock().unwrap().remove(&pane_id);
                let mut pending = unsafe { Box::from_raw(raw_ptr) };
                if let (Some(mut reader), Some(cb)) =
                    (pending.reader.take(), pending.on_wake.take())
                {
                    if matches!(err, Some(ERROR_BROKEN_PIPE | ERROR_HANDLE_EOF)) {
                        reader.mark_eof();
                    }
                    cb(reader);
                }
                return Ok(IdleCancelHandle(Box::new(|| {})));
            }
        }
        // On both `ok != 0` and `ERROR_IO_PENDING`, Windows queues the completion
        // packet to IOCP (because FILE_SKIP_COMPLETION_PORT_ON_SUCCESS is unset).
        let active = iocp.active.clone();
        Ok(IdleCancelHandle(Box::new(move || {
            let target = active.lock().unwrap().get(&pane_id).copied();
            if let Some((pipe_handle, ov_addr)) = target {
                unsafe {
                    CancelIoEx(pipe_handle as HANDLE, ov_addr as *const OVERLAPPED);
                }
            }
        })))
    }
}

#[cfg(unix)]
fn unix_poll_read(
    reader: &mut dyn Read,
    fd: std::os::fd::RawFd,
    buf: &mut [u8],
    timeout: Option<Duration>,
) -> io::Result<ReadOrIdle> {
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    loop {
        let timeout_ms = match deadline {
            Some(dl) => {
                let rem = dl.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    return Ok(ReadOrIdle::Idle);
                }
                rem.as_millis().min(i32::MAX as u128) as libc::c_int
            }
            None => -1,
        };
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if rc == 0 {
            return Ok(ReadOrIdle::Idle);
        }
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return match reader.read(buf) {
            Ok(0) => Ok(ReadOrIdle::Eof),
            Ok(n) => Ok(ReadOrIdle::Bytes(n)),
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => Err(err),
        };
    }
}

#[cfg(unix)]
mod unix_poller {
    use std::collections::HashMap;
    use std::os::fd::RawFd;
    use std::sync::{Arc, Mutex, OnceLock};

    use super::IdleCancelHandle;

    struct ParkedEntry {
        fd: RawFd,
        wake_now: bool,
        on_wake: Box<dyn FnOnce() + Send>,
    }

    struct UnixIdlePoller {
        entries: Arc<Mutex<HashMap<u64, ParkedEntry>>>,
        wake_write_fd: RawFd,
    }

    impl UnixIdlePoller {
        fn global() -> &'static Self {
            static POLLER: OnceLock<UnixIdlePoller> = OnceLock::new();
            POLLER.get_or_init(|| {
                let mut fds = [0 as libc::c_int; 2];
                assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0, "pipe failed");
                for fd in fds {
                    unsafe {
                        let flags = libc::fcntl(fd, libc::F_GETFL);
                        libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                        let fd_flags = libc::fcntl(fd, libc::F_GETFD);
                        libc::fcntl(fd, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                    }
                }
                let wake_read_fd = fds[0];
                let wake_write_fd = fds[1];
                let entries: Arc<Mutex<HashMap<u64, ParkedEntry>>> =
                    Arc::new(Mutex::new(HashMap::new()));
                let worker_entries = entries.clone();
                std::thread::Builder::new()
                    .name("lyrel-idle-wake".to_string())
                    .spawn(move || {
                        let mut poll_fds: Vec<libc::pollfd> = Vec::new();
                        let mut pane_ids: Vec<u64> = Vec::new();
                        let mut drain_buf = [0u8; 64];
                        loop {
                            let mut ready_callbacks: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
                            poll_fds.clear();
                            pane_ids.clear();
                            poll_fds.push(libc::pollfd {
                                fd: wake_read_fd,
                                events: libc::POLLIN,
                                revents: 0,
                            });
                            {
                                let mut map = worker_entries.lock().unwrap();
                                let manual: Vec<u64> = map
                                    .iter()
                                    .filter_map(|(&id, e)| e.wake_now.then_some(id))
                                    .collect();
                                for id in manual {
                                    if let Some(entry) = map.remove(&id) {
                                        ready_callbacks.push(entry.on_wake);
                                    }
                                }
                                for (&id, entry) in map.iter() {
                                    pane_ids.push(id);
                                    poll_fds.push(libc::pollfd {
                                        fd: entry.fd,
                                        events: libc::POLLIN,
                                        revents: 0,
                                    });
                                }
                            }
                            for cb in ready_callbacks.drain(..) {
                                cb();
                            }
                            let rc = unsafe {
                                libc::poll(
                                    poll_fds.as_mut_ptr(),
                                    poll_fds.len() as libc::nfds_t,
                                    -1,
                                )
                            };
                            if rc <= 0 {
                                continue;
                            }
                            if poll_fds[0].revents != 0 {
                                while unsafe {
                                    libc::read(
                                        wake_read_fd,
                                        drain_buf.as_mut_ptr().cast(),
                                        drain_buf.len(),
                                    )
                                } > 0
                                {}
                            }
                            {
                                let mut map = worker_entries.lock().unwrap();
                                for (idx, &pane_id) in pane_ids.iter().enumerate() {
                                    if poll_fds[idx + 1].revents != 0 {
                                        if let Some(entry) = map.remove(&pane_id) {
                                            ready_callbacks.push(entry.on_wake);
                                        }
                                    }
                                }
                            }
                            for cb in ready_callbacks {
                                cb();
                            }
                        }
                    })
                    .expect("spawn Unix idle wake poller thread");
                UnixIdlePoller {
                    entries,
                    wake_write_fd,
                }
            })
        }

        fn nudge(&self) {
            let b = [1u8];
            unsafe {
                let _ = libc::write(self.wake_write_fd, b.as_ptr().cast(), 1);
            }
        }
    }

    pub(super) fn park<T: Send + 'static>(
        pane_id: u64,
        fd: RawFd,
        payload: T,
        on_wake: impl FnOnce(T) + Send + 'static,
    ) -> IdleCancelHandle {
        let poller = UnixIdlePoller::global();
        poller.entries.lock().unwrap().insert(
            pane_id,
            ParkedEntry {
                fd,
                wake_now: false,
                on_wake: Box::new(move || on_wake(payload)),
            },
        );
        poller.nudge();
        IdleCancelHandle(Box::new(move || {
            let poller = UnixIdlePoller::global();
            if let Some(entry) = poller.entries.lock().unwrap().get_mut(&pane_id) {
                entry.wake_now = true;
            }
            poller.nudge();
        }))
    }
}
