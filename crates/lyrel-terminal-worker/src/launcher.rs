//! Short-lived `--launch` Launcher that spawns a detached `--serve --record-id <id>` worker
//! outside the parent process tree (POSIX `setsid`; Windows `CREATE_NEW_PROCESS_GROUP |
//! DETACHED_PROCESS | CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB`), waits for
//! `ready <socketPath>` (`READY_TIMEOUT = 15s`, `LAUNCH_TIMEOUT = 20s`), prints
//! `{ "pid", "socketPath" }` JSON, and exits immediately.

use std::fs::OpenOptions;
#[cfg(not(windows))]
use std::io::{BufRead, BufReader};
#[cfg(any(windows, test))]
use std::io::Write;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{ensure_private_dir, ensure_private_file};
#[cfg(not(windows))]
use crate::ipc::IpcListener;
use crate::ipc::IpcError;
use crate::records::validate_record_id;
use crate::self_copy::{SelfCopyError, ensure_self_copy};
use crate::{LAUNCH_TIMEOUT, READY_TIMEOUT, TERMINAL_WORKER_PROTOCOL_VERSION};

/// Returns the stderr log file path `$LYREL_HOME/terminal-worker.log`.
pub fn worker_log_path(home: &Path) -> PathBuf {
    home.join("terminal-worker.log")
}

/// Configuration for launching a detached terminal worker.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    /// Isolated `$LYREL_HOME` directory.
    pub home: PathBuf,
    /// Source executable path to self-copy (or run directly when `copied == false`).
    pub source_exe: PathBuf,
    /// Lyrel version string used for `<version>-<hash>` self-copy directory naming.
    pub version: String,
    /// Optional `shell-integration/` source directory to copy beside the worker executable.
    pub shell_integration_src: Option<PathBuf>,
    /// Optional explicit record ID (UUID v4 generated if `None`).
    pub record_id: Option<String>,
    /// Protocol version advertised by the spawned worker (defaults to current `v1`).
    pub protocol_version: u32,
    /// Whether to start the worker in `previous` draining mode.
    pub draining: bool,
    /// Whether to self-copy the executable + `shell-integration/` before launching.
    pub copied: bool,
    /// Timeout waiting for `ready <socketPath>` (`READY_TIMEOUT = 15s`).
    pub ready_timeout: Duration,
    /// Total launch timeout (`LAUNCH_TIMEOUT = 20s`).
    pub launch_timeout: Duration,
    /// Optional override for the worker's first-connect orphan timeout (`30s` default).
    pub first_connect_timeout: Option<Duration>,
    /// Optional override for the worker's orphan sweep interval (`10s` default).
    pub orphan_sweep_interval: Option<Duration>,
}

impl LaunchConfig {
    /// Creates a standard launch configuration for `home` using the current executable.
    pub fn new(home: PathBuf) -> std::io::Result<Self> {
        Ok(Self {
            home,
            source_exe: std::env::current_exe()?,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            shell_integration_src: None,
            record_id: None,
            protocol_version: TERMINAL_WORKER_PROTOCOL_VERSION,
            draining: false,
            copied: true,
            ready_timeout: READY_TIMEOUT,
            launch_timeout: LAUNCH_TIMEOUT,
            first_connect_timeout: None,
            orphan_sweep_interval: None,
        })
    }
}

/// JSON output emitted by `--launch` once the detached worker signals readiness.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchResult {
    /// Detached worker OS PID.
    pub pid: u32,
    /// Private local IPC endpoint bound by the worker.
    pub socket_path: String,
    /// Record ID embedded in the worker's command line and `<pid>.json`.
    #[serde(default)]
    pub record_id: String,
    /// Self-copy directory when `copied == true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_dir: Option<PathBuf>,
    /// Whether the worker launched from a self-copied directory.
    #[serde(default)]
    pub copied: bool,
    /// On Windows, whether `CREATE_BREAKAWAY_FROM_JOB` was applied cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakaway_applied: Option<bool>,
}

/// Errors produced by the detached worker launcher.
#[derive(Debug, Error)]
pub enum LaunchError {
    /// Self-copy preparation failed.
    #[error("worker self-copy failed: {0}")]
    SelfCopy(#[from] SelfCopyError),
    /// Ready IPC setup or accept failed.
    #[error("worker ready IPC error: {0}")]
    Ipc(#[from] IpcError),
    /// Underlying IO error.
    #[error("worker launch IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Invalid record ID.
    #[error("worker record error: {0}")]
    Record(#[from] crate::records::RecordError),
    /// Worker reported an explicit startup error over the ready pipe.
    #[error("worker startup failed: {0}")]
    WorkerReported(String),
    /// Worker failed to send `ready <socketPath>` before timeout expired.
    #[error("worker launch timed out after {0:?}")]
    Timeout(Duration),
    /// Ready pipe closed before sending a valid `ready <socketPath>` line.
    #[error("worker ready pipe closed with invalid response: {0}")]
    InvalidReadyResponse(String),
}

/// Spawns a detached terminal worker process, waits for `ready <socketPath>`, and returns immediately.
pub fn launch_detached_worker(cfg: &LaunchConfig) -> Result<LaunchResult, LaunchError> {
    let launch_start = Instant::now();
    let launch_deadline = launch_start + cfg.launch_timeout;

    ensure_private_dir(&cfg.home)?;
    let record_id = cfg
        .record_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    validate_record_id(&record_id)?;

    let (exe_path, copy_dir, copied) = if cfg.copied {
        let copy = ensure_self_copy(
            &cfg.home,
            &cfg.source_exe,
            &cfg.version,
            cfg.shell_integration_src.as_deref(),
        )?;
        (copy.executable_path, Some(copy.copy_dir), true)
    } else {
        (cfg.source_exe.clone(), None, false)
    };

    let ready_listener = ReadyListener::bind_ephemeral("tw-ready")?;
    let ready_endpoint = ready_listener.endpoint().to_owned();

    let log_path = worker_log_path(&cfg.home);
    let build_base_args = |breakaway_applied: Option<bool>| -> Vec<String> {
        let mut args = vec![
            "--serve".to_owned(),
            "--record-id".to_owned(),
            record_id.clone(),
            "--home".to_owned(),
            cfg.home.to_string_lossy().into_owned(),
            "--ready-pipe".to_owned(),
            ready_endpoint.clone(),
            "--protocol-version".to_owned(),
            cfg.protocol_version.to_string(),
        ];
        if cfg.draining {
            args.push("--draining".to_owned());
        }
        if copied {
            args.push("--copied".to_owned());
        }
        if let Some(ref dir) = copy_dir {
            args.push("--copy-dir".to_owned());
            args.push(dir.to_string_lossy().into_owned());
        }
        if let Some(ba) = breakaway_applied {
            args.push("--breakaway-applied".to_owned());
            args.push(ba.to_string());
        }
        if let Some(timeout) = cfg.first_connect_timeout {
            args.push("--first-connect-timeout-ms".to_owned());
            args.push(timeout.as_millis().to_string());
        }
        if let Some(interval) = cfg.orphan_sweep_interval {
            args.push("--orphan-sweep-ms".to_owned());
            args.push(interval.as_millis().to_string());
        }
        args
    };

    let (pid, breakaway_applied) = spawn_detached(&exe_path, &log_path, &build_base_args)?;

    let now = Instant::now();
    let remaining_launch = launch_deadline.saturating_duration_since(now);
    let wait_budget = cfg.ready_timeout.min(remaining_launch);
    if wait_budget.is_zero() {
        return Err(LaunchError::Timeout(cfg.launch_timeout));
    }

    let (tx, rx) = std::sync::mpsc::channel();
    thread_wait_ready(ready_listener, wait_budget, tx);

    let ready_line = match rx.recv_timeout(wait_budget) {
        Ok(Ok(line)) => line,
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err(LaunchError::Timeout(wait_budget)),
    };

    let socket_path = if let Some(rest) = ready_line.strip_prefix("ready ") {
        rest.trim().to_owned()
    } else if let Some(msg) = ready_line.strip_prefix("error ") {
        return Err(LaunchError::WorkerReported(msg.trim().to_owned()));
    } else {
        return Err(LaunchError::InvalidReadyResponse(ready_line));
    };

    if socket_path.is_empty() {
        return Err(LaunchError::InvalidReadyResponse(ready_line));
    }

    Ok(LaunchResult {
        pid,
        socket_path,
        record_id,
        copy_dir,
        copied,
        breakaway_applied,
    })
}

enum ReadyListener {
    #[cfg(not(windows))]
    Ipc(IpcListener),
    #[cfg(windows)]
    WinPipe(win_ready::WinReadyPipe),
}

impl ReadyListener {
    fn bind_ephemeral(tag: &str) -> Result<Self, IpcError> {
        #[cfg(not(windows))]
        {
            Ok(Self::Ipc(IpcListener::bind_ephemeral(tag)?))
        }
        #[cfg(windows)]
        {
            Ok(Self::WinPipe(win_ready::WinReadyPipe::bind_ephemeral(tag)?))
        }
    }

    fn endpoint(&self) -> &str {
        match self {
            #[cfg(not(windows))]
            Self::Ipc(l) => l.endpoint(),
            #[cfg(windows)]
            Self::WinPipe(l) => l.endpoint(),
        }
    }

    fn accept_and_read_line(self, read_timeout: Duration) -> Result<String, LaunchError> {
        match self {
            #[cfg(not(windows))]
            Self::Ipc(listener) => {
                let stream = listener.accept()?;
                // Best-effort timeout: on macOS XNU, if the worker writes `ready ...` and
                // immediately closes its socket before `accept()` returns, `setsockopt(SO_RCVTIMEO)`
                // returns `EINVAL` (`os error 22`) even though the buffered line is readable.
                let _ = stream.set_read_timeout(Some(read_timeout));
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    return Err(LaunchError::InvalidReadyResponse(
                        "unexpected EOF on ready pipe".to_owned(),
                    ));
                }
                Ok(line.trim_end().to_owned())
            }
            #[cfg(windows)]
            Self::WinPipe(pipe) => pipe.accept_and_read_line(read_timeout),
        }
    }
}

#[cfg(windows)]
mod win_ready {
    use std::ffi::OsStr;
    use std::io;
    use std::ptr;
    use std::time::{Duration, Instant};

    use uuid::Uuid;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_CONNECTED,
        HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
    };
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

    use super::LaunchError;
    use crate::win_security::{owner_only_security_descriptor, to_wide_nul};

    struct EventGuard(HANDLE);

    impl EventGuard {
        fn new() -> io::Result<Self> {
            let h = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if h.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(h))
        }
    }

    impl Drop for EventGuard {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    pub struct WinReadyPipe {
        endpoint: String,
        handle: HANDLE,
    }

    // SAFETY: `handle` is an owned Win32 Named Pipe handle transferred exclusively to the waiter thread.
    unsafe impl Send for WinReadyPipe {}

    impl Drop for WinReadyPipe {
        fn drop(&mut self) {
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                unsafe {
                    DisconnectNamedPipe(self.handle);
                    CloseHandle(self.handle);
                }
            }
        }
    }

    impl WinReadyPipe {
        pub fn bind_ephemeral(tag: &str) -> io::Result<Self> {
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
            let wide = to_wide_nul(OsStr::new(&endpoint));
            let (sd, _sddl) = owner_only_security_descriptor()?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.as_raw(),
                bInheritHandle: 0,
            };
            let handle = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    8192,
                    8192,
                    0,
                    &sa,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { endpoint, handle })
        }

        pub fn endpoint(&self) -> &str {
            &self.endpoint
        }

        pub fn accept_and_read_line(self, timeout: Duration) -> Result<String, LaunchError> {
            let deadline = Instant::now() + timeout;
            let connect_ev = EventGuard::new()?;
            let mut connect_ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            connect_ov.hEvent = connect_ev.0;

            let ok = unsafe { ConnectNamedPipe(self.handle, &mut connect_ov) };
            if ok == 0 {
                let err = io::Error::last_os_error();
                let code = err.raw_os_error().unwrap_or(0);
                if code == ERROR_PIPE_CONNECTED as i32 || code == ERROR_NO_DATA as i32 {
                    // Client connected (and possibly already wrote & closed) before ConnectNamedPipe.
                } else if code == ERROR_IO_PENDING as i32 {
                    let wait_ms = deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(u32::MAX as u128) as u32;
                    let rc = unsafe { WaitForSingleObject(connect_ev.0, wait_ms) };
                    if rc == WAIT_TIMEOUT {
                        unsafe {
                            CancelIoEx(self.handle, &connect_ov);
                            let mut ignored = 0u32;
                            GetOverlappedResult(self.handle, &connect_ov, &mut ignored, 1);
                        }
                        return Err(LaunchError::Timeout(timeout));
                    }
                    if rc != WAIT_OBJECT_0 {
                        unsafe {
                            CancelIoEx(self.handle, &connect_ov);
                            let mut ignored = 0u32;
                            GetOverlappedResult(self.handle, &connect_ov, &mut ignored, 1);
                        }
                        return Err(io::Error::last_os_error().into());
                    }
                    let mut ignored = 0u32;
                    let res_ok =
                        unsafe { GetOverlappedResult(self.handle, &connect_ov, &mut ignored, 0) };
                    if res_ok == 0 {
                        let res_err = io::Error::last_os_error();
                        let res_code = res_err.raw_os_error().unwrap_or(0);
                        if res_code != ERROR_PIPE_CONNECTED as i32
                            && res_code != ERROR_NO_DATA as i32
                        {
                            return Err(res_err.into());
                        }
                    }
                } else {
                    return Err(err.into());
                }
            }

            let mut buf = Vec::with_capacity(256);
            let mut chunk = [0u8; 256];
            loop {
                if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line = String::from_utf8_lossy(&buf[..pos])
                        .trim_end_matches('\r')
                        .trim_end()
                        .to_owned();
                    return Ok(line);
                }

                let read_ev = EventGuard::new()?;
                let mut read_ov: OVERLAPPED = unsafe { std::mem::zeroed() };
                read_ov.hEvent = read_ev.0;
                let mut bytes_read: u32 = 0;

                let read_ok = unsafe {
                    ReadFile(
                        self.handle,
                        chunk.as_mut_ptr(),
                        chunk.len() as u32,
                        &mut bytes_read,
                        &mut read_ov,
                    )
                };
                if read_ok == 0 {
                    let err = io::Error::last_os_error();
                    let code = err.raw_os_error().unwrap_or(0);
                    if code == ERROR_BROKEN_PIPE as i32 || code == ERROR_NO_DATA as i32 {
                        break;
                    }
                    if code != ERROR_IO_PENDING as i32 {
                        return Err(err.into());
                    }
                    let remain_ms = deadline
                        .saturating_duration_since(Instant::now())
                        .as_millis()
                        .min(u32::MAX as u128) as u32;
                    if remain_ms == 0 {
                        unsafe {
                            CancelIoEx(self.handle, &read_ov);
                            let mut ignored = 0u32;
                            GetOverlappedResult(self.handle, &read_ov, &mut ignored, 1);
                        }
                        return Err(LaunchError::Timeout(timeout));
                    }
                    let rc = unsafe { WaitForSingleObject(read_ev.0, remain_ms) };
                    if rc == WAIT_TIMEOUT {
                        unsafe {
                            CancelIoEx(self.handle, &read_ov);
                            let mut ignored = 0u32;
                            GetOverlappedResult(self.handle, &read_ov, &mut ignored, 1);
                        }
                        return Err(LaunchError::Timeout(timeout));
                    }
                    if rc != WAIT_OBJECT_0 {
                        unsafe {
                            CancelIoEx(self.handle, &read_ov);
                            let mut ignored = 0u32;
                            GetOverlappedResult(self.handle, &read_ov, &mut ignored, 1);
                        }
                        return Err(io::Error::last_os_error().into());
                    }
                    let res_ok =
                        unsafe { GetOverlappedResult(self.handle, &read_ov, &mut bytes_read, 0) };
                    if res_ok == 0 {
                        let res_err = io::Error::last_os_error();
                        let res_code = res_err.raw_os_error().unwrap_or(0);
                        if res_code == ERROR_BROKEN_PIPE as i32
                            || res_code == ERROR_NO_DATA as i32
                        {
                            break;
                        }
                        return Err(res_err.into());
                    }
                }
                if bytes_read == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..bytes_read as usize]);
            }

            if buf.is_empty() {
                return Err(LaunchError::InvalidReadyResponse(
                    "unexpected EOF on ready pipe".to_owned(),
                ));
            }
            Ok(String::from_utf8_lossy(&buf).trim_end().to_owned())
        }
    }
}

fn thread_wait_ready(
    listener: ReadyListener,
    read_timeout: Duration,
    tx: std::sync::mpsc::Sender<Result<String, LaunchError>>,
) {
    let _ = std::thread::Builder::new()
        .name("tw-launch-ready".to_owned())
        .spawn(move || {
            let res = listener.accept_and_read_line(read_timeout);
            let _ = tx.send(res);
        });
}

fn open_log_file(log_path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = log_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        ensure_private_dir(parent)?;
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(log_path)?;
    let _ = ensure_private_file(log_path);
    Ok(file)
}

#[cfg(windows)]
fn append_log_line(log_path: &Path, line: &str) {
    if let Ok(mut file) = open_log_file(log_path) {
        let _ = writeln!(file, "{line}");
    }
}

#[cfg(unix)]
fn spawn_detached(
    exe_path: &Path,
    log_path: &Path,
    build_args: &dyn Fn(Option<bool>) -> Vec<String>,
) -> std::io::Result<(u32, Option<bool>)> {
    use std::os::unix::process::CommandExt;

    let stderr_file = open_log_file(log_path)?;
    let mut cmd = Command::new(exe_path);
    cmd.args(build_args(None))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file));

    // SAFETY: `libc::setsid()` is async-signal-safe and detaches the child into a new session
    // and process group without allocating or touching locks.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let child = cmd.spawn()?;
    let pid = child.id();
    drop(child);
    Ok((pid, None))
}

#[cfg(windows)]
fn spawn_detached(
    exe_path: &Path,
    log_path: &Path,
    build_args: &dyn Fn(Option<bool>) -> Vec<String>,
) -> std::io::Result<(u32, Option<bool>)> {
    use std::ffi::OsStr;
    use std::os::windows::io::AsRawHandle;
    use std::ptr;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE, SetHandleInformation,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW,
        DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
        InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
        PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
        STARTUPINFOEXW, UpdateProcThreadAttribute,
    };

    use crate::win_security::to_wide_nul;

    fn quote_win_arg(arg: &str) -> String {
        if !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\x0b', '"']) {
            return arg.to_owned();
        }
        let mut out = String::from("\"");
        let mut backslashes = 0usize;
        for ch in arg.chars() {
            if ch == '\\' {
                backslashes += 1;
            } else if ch == '"' {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            } else {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
        out.extend(std::iter::repeat_n('\\', backslashes * 2));
        out.push('"');
        out
    }

    fn build_cmdline(exe: &Path, args: &[String]) -> Vec<u16> {
        let mut line = quote_win_arg(&exe.to_string_lossy());
        for arg in args {
            line.push(' ');
            line.push_str(&quote_win_arg(arg));
        }
        to_wide_nul(OsStr::new(&line))
    }

    fn spawn_with_flags(
        exe_path: &Path,
        args: &[String],
        log_path: &Path,
        creation_flags: u32,
    ) -> std::io::Result<u32> {
        let sa_inherit = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: ptr::null_mut(),
            bInheritHandle: 1,
        };
        let nul_wide = to_wide_nul(OsStr::new("NUL"));
        // SAFETY: Opens `NUL` with inheritable handle solely for detached child stdin/stdout.
        let nul_handle: HANDLE = unsafe {
            CreateFileW(
                nul_wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                &sa_inherit,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if nul_handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }

        let stderr_file = match open_log_file(log_path) {
            Ok(f) => f,
            Err(err) => {
                unsafe { CloseHandle(nul_handle) };
                return Err(err);
            }
        };
        let stderr_handle = stderr_file.as_raw_handle() as HANDLE;
        // Ensure strictly the stderr log handle is inheritable.
        if unsafe { SetHandleInformation(stderr_handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) }
            == 0
        {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(nul_handle) };
            return Err(err);
        }

        // Restrict inheritance EXCLUSIVELY to `[nul_handle, stderr_handle]` so no launcher
        // stdout/stderr pipes leak into the detached worker.
        let mut attr_size: usize = 0;
        unsafe {
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_size);
        }
        let mut attr_buf = vec![0u64; attr_size.div_ceil(8)];
        let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
        if unsafe { InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) } == 0 {
            let err = std::io::Error::last_os_error();
            unsafe { CloseHandle(nul_handle) };
            return Err(err);
        }

        let mut inherit_list: [HANDLE; 2] = [nul_handle, stderr_handle];
        let update_ok = unsafe {
            UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                inherit_list.as_mut_ptr().cast(),
                std::mem::size_of_val(&inherit_list),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if update_ok == 0 {
            let err = std::io::Error::last_os_error();
            unsafe {
                DeleteProcThreadAttributeList(attr_list);
                CloseHandle(nul_handle);
            }
            return Err(err);
        }

        let mut si: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = nul_handle;
        si.StartupInfo.hStdOutput = nul_handle;
        si.StartupInfo.hStdError = stderr_handle;
        si.lpAttributeList = attr_list;

        let exe_wide = to_wide_nul(exe_path.as_os_str());
        let mut cmdline = build_cmdline(exe_path, args);
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

        // SAFETY: Valid UTF-16 application/cmdline, explicit handle allowlist prevents pipe leaks.
        let ok = unsafe {
            CreateProcessW(
                exe_wide.as_ptr(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                creation_flags | EXTENDED_STARTUPINFO_PRESENT,
                ptr::null(),
                ptr::null(),
                &si.StartupInfo,
                &mut pi,
            )
        };
        let last_err = if ok == 0 {
            Some(std::io::Error::last_os_error())
        } else {
            None
        };

        unsafe {
            DeleteProcThreadAttributeList(attr_list);
            CloseHandle(nul_handle);
        }
        drop(stderr_file);

        if let Some(err) = last_err {
            return Err(err);
        }

        let pid = pi.dwProcessId;
        // Close handles immediately — detached worker lifetime is independent of launcher.
        unsafe {
            CloseHandle(pi.hThread);
            CloseHandle(pi.hProcess);
        }
        Ok(pid)
    }

    let fallback_flags = CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS | CREATE_NO_WINDOW;
    if std::env::var("LYREL_TEST_ISOLATED").as_deref() == Ok("1") {
        // Keep test-spawned terminal workers inside the test runner's Job Object so they cannot
        // outlive an aborted test run or hold inherited pipes open.
        let pid = spawn_with_flags(exe_path, &build_args(Some(false)), log_path, fallback_flags)?;
        return Ok((pid, Some(false)));
    }
    let full_flags = fallback_flags | CREATE_BREAKAWAY_FROM_JOB;
    match spawn_with_flags(exe_path, &build_args(Some(true)), log_path, full_flags) {
        Ok(pid) => Ok((pid, Some(true))),
        Err(err) if err.raw_os_error() == Some(5 /* ERROR_ACCESS_DENIED */) => {
            append_log_line(
                log_path,
                &format!(
                    "[launcher] CREATE_BREAKAWAY_FROM_JOB denied ({err}); retrying detached without breakaway"
                ),
            );
            let pid =
                spawn_with_flags(exe_path, &build_args(Some(false)), log_path, fallback_flags)?;
            Ok((pid, Some(false)))
        }
        Err(err) => {
            append_log_line(
                log_path,
                &format!("[launcher] failed to spawn detached worker: {err}"),
            );
            Err(err)
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn spawn_detached(
    exe_path: &Path,
    log_path: &Path,
    build_args: &dyn Fn(Option<bool>) -> Vec<String>,
) -> std::io::Result<(u32, Option<bool>)> {
    let stderr_file = open_log_file(log_path)?;
    let child = Command::new(exe_path)
        .args(build_args(None))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr_file))
        .spawn()?;
    let pid = child.id();
    drop(child);
    Ok((pid, None))
}

/// CLI entrypoint for `--launch`. Prints `{"pid":...,"socketPath":...}` JSON to stdout and exits.
pub fn run_launch_cli(args: &[String]) -> Result<(), String> {
    let home = flag_value(args, "--home")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LYREL_HOME").map(PathBuf::from))
        .ok_or_else(|| "--home or LYREL_HOME is required for --launch".to_owned())?;

    let mut cfg = LaunchConfig::new(home).map_err(|e| e.to_string())?;
    if let Some(src) = flag_value(args, "--source-exe") {
        cfg.source_exe = PathBuf::from(src);
    }
    if let Some(ver) = flag_value(args, "--version") {
        cfg.version = ver;
    }
    if let Some(si) = flag_value(args, "--shell-integration") {
        cfg.shell_integration_src = Some(PathBuf::from(si));
    }
    if let Some(id) = flag_value(args, "--record-id") {
        cfg.record_id = Some(id);
    }
    if let Some(proto) = flag_value(args, "--protocol-version") {
        cfg.protocol_version = proto
            .parse()
            .map_err(|_| format!("invalid --protocol-version: {proto}"))?;
    }
    if has_flag(args, "--draining") {
        cfg.draining = true;
    }
    if has_flag(args, "--no-copy") {
        cfg.copied = false;
    }
    if let Some(ms) = flag_value(args, "--first-connect-timeout-ms") {
        let parsed: u64 = ms
            .parse()
            .map_err(|_| format!("invalid --first-connect-timeout-ms: {ms}"))?;
        cfg.first_connect_timeout = Some(Duration::from_millis(parsed));
    }
    if let Some(ms) = flag_value(args, "--orphan-sweep-ms") {
        let parsed: u64 = ms
            .parse()
            .map_err(|_| format!("invalid --orphan-sweep-ms: {ms}"))?;
        cfg.orphan_sweep_interval = Some(Duration::from_millis(parsed));
    }

    let result = launch_detached_worker(&cfg).map_err(|e| e.to_string())?;
    let json = serde_json::json!({
        "pid": result.pid,
        "socketPath": result.socket_path,
    });
    println!("{json}");
    Ok(())
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::connect_ipc;

    #[test]
    fn thread_wait_ready_succeeds_when_peer_writes_and_closes_before_accept() {
        let listener = ReadyListener::bind_ephemeral("tw-ready-test").expect("bind ready listener");
        let endpoint = listener.endpoint().to_owned();

        // Connect, write ready line, and immediately drop the client socket BEFORE
        // `thread_wait_ready` runs `accept()` + `set_read_timeout()`, reproducing the
        // macOS XNU `SO_RCVTIMEO` `EINVAL` race.
        {
            let mut client = connect_ipc(&endpoint, Duration::from_secs(2)).expect("connect");
            writeln!(client, "ready /tmp/test-worker.sock").expect("write ready");
            client.flush().expect("flush ready");
        }
        std::thread::sleep(Duration::from_millis(20));

        let (tx, rx) = std::sync::mpsc::channel();
        thread_wait_ready(listener, Duration::from_secs(5), tx);

        let line = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("ready recv")
            .expect("ready line must succeed after peer close");
        assert_eq!(line, "ready /tmp/test-worker.sock");
    }
}
