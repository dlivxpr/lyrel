//! Controlled stdio child-process channel for [`super::Host`] (ADR-0003).
//!
//! Both `LocalHost` and `RemoteHost` (over `lyrel-server` control v25+) expose
//! the same bidirectional stdio handle so consumers such as `LspClient` can
//! spawn and manage language servers identically on local and remote hosts.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Bounded event channel capacity for a single managed stdio child process on
/// `LocalHost`. Combined with [`crate::daemon::control::STDIO_CHUNK_BYTES`],
/// this bounds in-memory unread output to ~2 MiB per process and applies OS
/// pipe backpressure to the child when the consumer slows down.
pub const STDIO_EVENT_CHANNEL_CAP: usize = 64;

/// Which standard output stream a [`crate::daemon::control::ControlEvent::StdioOutput`]
/// chunk originated from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StdioStream {
    Stdout,
    Stderr,
}

/// Specification for spawning a controlled stdio child process on a [`super::Host`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StdioProcessSpec {
    /// Executable name or absolute path on the target Host.
    pub program: String,
    /// Arguments passed directly to the process (never through a shell).
    #[serde(default)]
    pub args: Vec<String>,
    /// Optional working directory on the target Host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    /// Environment variable overrides applied on top of the Host's environment.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl StdioProcessSpec {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
            env: BTreeMap::new(),
        }
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args = args.into_iter().map(Into::into).collect();
        self
    }

    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }
}

/// One output or lifecycle event emitted by a managed stdio child process.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StdioProcessEvent {
    /// Bytes read from the child's stdout.
    Stdout(Vec<u8>),
    /// Bytes read from the child's stderr.
    Stderr(Vec<u8>),
    /// The child exited (or the transport closed) and no further output will arrive.
    Exited { code: Option<i32> },
}

/// Transport-specific control surface behind a [`StdioProcessHandle`].
pub trait StdioProcessControl: Send + Sync {
    /// Write bytes to the child's stdin and flush.
    fn write_stdin(&self, bytes: &[u8]) -> io::Result<()>;

    /// Close the child's stdin (EOF) without forcibly killing the process.
    fn close_stdin(&self) -> io::Result<()>;

    /// Explicitly terminate and reap the child process (idempotent).
    fn kill(&self) -> io::Result<()>;

    /// Best-effort non-blocking termination used from `Drop` so dropping a
    /// handle on a UI thread never blocks waiting for a remote round trip.
    fn kill_async(&self) {
        let _ = self.kill();
    }

    /// Notify the backend that `bytes` of stdout/stderr payload were consumed
    /// by the caller, allowing credit-based flow control to replenish its window.
    fn on_consumed(&self, _bytes: usize) {}

    /// Optional OS process identifier on the owning Host (for diagnostics/tests).
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// Handle to a managed stdio child process on a [`super::Host`].
///
/// Dropping this handle terminates and reaps the child process on the owning
/// Host unless ownership was transferred via [`StdioProcessHandle::into_streams`].
pub struct StdioProcessHandle {
    rx: smol::channel::Receiver<StdioProcessEvent>,
    control: Option<Arc<dyn StdioProcessControl>>,
}

impl StdioProcessHandle {
    pub fn new(
        rx: smol::channel::Receiver<StdioProcessEvent>,
        control: Arc<dyn StdioProcessControl>,
    ) -> Self {
        Self {
            rx,
            control: Some(control),
        }
    }

    fn control(&self) -> &Arc<dyn StdioProcessControl> {
        self.control
            .as_ref()
            .expect("StdioProcessHandle control is only taken in into_streams")
    }

    fn note_consumed(&self, event: &StdioProcessEvent) {
        match event {
            StdioProcessEvent::Stdout(bytes) | StdioProcessEvent::Stderr(bytes) => {
                if !bytes.is_empty() {
                    self.control().on_consumed(bytes.len());
                }
            }
            StdioProcessEvent::Exited { .. } => {}
        }
    }

    /// Block until the next stdout/stderr/exit event arrives, or `None` when
    /// the event channel is closed.
    pub fn recv(&self) -> Option<StdioProcessEvent> {
        let event = self.rx.recv_blocking().ok()?;
        self.note_consumed(&event);
        Some(event)
    }

    /// Non-blocking attempt to receive the next event.
    pub fn try_recv(&self) -> Result<StdioProcessEvent, smol::channel::TryRecvError> {
        let event = self.rx.try_recv()?;
        self.note_consumed(&event);
        Ok(event)
    }

    /// Asynchronously wait for the next event.
    pub async fn recv_async(&self) -> Option<StdioProcessEvent> {
        let event = self.rx.recv().await.ok()?;
        self.note_consumed(&event);
        Some(event)
    }

    /// Write bytes to the child's stdin.
    pub fn write_stdin(&self, bytes: &[u8]) -> io::Result<()> {
        self.control().write_stdin(bytes)
    }

    /// Close the child's stdin (sending EOF) without killing the process.
    pub fn close_stdin(&self) -> io::Result<()> {
        self.control().close_stdin()
    }

    /// Explicitly terminate and reap the child process (idempotent).
    pub fn kill(&self) -> io::Result<()> {
        self.control().kill()
    }

    /// Explicitly terminate and reap the child process, consuming the handle.
    pub fn close(mut self) -> io::Result<()> {
        if let Some(control) = self.control.take() {
            control.kill()
        } else {
            Ok(())
        }
    }

    /// Optional OS process identifier on the owning Host.
    pub fn pid(&self) -> Option<u32> {
        self.control().pid()
    }

    /// Split this handle into a synchronous `Read` stdout stream, a synchronous
    /// `Write` stdin stream, and a lifetime guard that terminates and reaps the
    /// child process on drop.
    ///
    /// Any `Stderr` chunks arriving while reading stdout are forwarded to
    /// `on_stderr` so stderr never stalls stdout framing. Designed to plug
    /// directly into `LspClient::from_streams`.
    pub fn into_streams(
        mut self,
        on_stderr: impl Fn(Vec<u8>) + Send + 'static,
    ) -> (StdioStdoutReader, StdioStdinWriter, StdioProcessGuard) {
        let control = self
            .control
            .take()
            .expect("StdioProcessHandle control is only taken once");
        let rx = self.rx.clone();
        let reader = StdioStdoutReader {
            rx,
            control: Arc::clone(&control),
            buf: Vec::new(),
            pos: 0,
            eof: false,
            on_stderr: Box::new(on_stderr),
        };
        let writer = StdioStdinWriter {
            control: Arc::clone(&control),
            closed: false,
        };
        let guard = StdioProcessGuard { control };
        (reader, writer, guard)
    }
}

impl Drop for StdioProcessHandle {
    fn drop(&mut self) {
        if let Some(control) = self.control.take() {
            control.kill_async();
        }
    }
}

/// Synchronous `std::io::Read` adapter over a managed stdio process's stdout.
pub struct StdioStdoutReader {
    rx: smol::channel::Receiver<StdioProcessEvent>,
    control: Arc<dyn StdioProcessControl>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    on_stderr: Box<dyn Fn(Vec<u8>) + Send + 'static>,
}

impl Read for StdioStdoutReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.pos < self.buf.len() {
                let avail = self.buf.len() - self.pos;
                let n = avail.min(out.len());
                out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
                self.pos += n;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Ok(n);
            }
            if self.eof {
                return Ok(0);
            }
            match self.rx.recv_blocking() {
                Ok(StdioProcessEvent::Stdout(bytes)) => {
                    if !bytes.is_empty() {
                        self.control.on_consumed(bytes.len());
                        self.buf = bytes;
                        self.pos = 0;
                    }
                }
                Ok(StdioProcessEvent::Stderr(bytes)) => {
                    if !bytes.is_empty() {
                        self.control.on_consumed(bytes.len());
                        (self.on_stderr)(bytes);
                    }
                }
                Ok(StdioProcessEvent::Exited { .. }) | Err(_) => {
                    self.eof = true;
                    return Ok(0);
                }
            }
        }
    }
}

/// Synchronous `std::io::Write` adapter over a managed stdio process's stdin.
///
/// Dropping this writer closes the child's stdin (sending EOF).
pub struct StdioStdinWriter {
    control: Arc<dyn StdioProcessControl>,
    closed: bool,
}

impl StdioStdinWriter {
    pub fn close(&mut self) -> io::Result<()> {
        if !self.closed {
            self.closed = true;
            self.control.close_stdin()?;
        }
        Ok(())
    }
}

impl Write for StdioStdinWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "stdio process stdin is closed",
            ));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        self.control.write_stdin(buf)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for StdioStdinWriter {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            let _ = self.control.close_stdin();
        }
    }
}

/// Lifetime guard returned by [`StdioProcessHandle::into_streams`].
///
/// Terminates and reaps the child process when dropped.
pub struct StdioProcessGuard {
    control: Arc<dyn StdioProcessControl>,
}

impl StdioProcessGuard {
    pub fn kill(&self) -> io::Result<()> {
        self.control.kill()
    }

    pub fn pid(&self) -> Option<u32> {
        self.control.pid()
    }
}

impl Drop for StdioProcessGuard {
    fn drop(&mut self) {
        self.control.kill_async();
    }
}

/// Resolve `program` on the local machine using `PATH` (and `PATHEXT` on
/// Windows). Returns `Ok(None)` when not found.
pub(crate) fn resolve_local_executable(program: &str) -> io::Result<Option<PathBuf>> {
    let program = program.trim();
    if program.is_empty() {
        return Ok(None);
    }
    let path = Path::new(program);
    let has_separator = program.contains('/') || (cfg!(windows) && program.contains('\\'));
    if has_separator || path.is_absolute() {
        return Ok(find_executable_candidate(path));
    }
    let Some(path_env) = std::env::var_os("PATH") else {
        return Ok(None);
    };
    Ok(std::env::split_paths(&path_env)
        .find_map(|dir| find_executable_candidate(&dir.join(program))))
}

fn find_executable_candidate(candidate: &Path) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if candidate.extension().is_some() && is_executable_file(candidate) {
            return Some(candidate.to_path_buf());
        }
        let exts = windows_pathext();
        let base = candidate.as_os_str();
        for ext in exts {
            let mut with_ext = base.to_os_string();
            with_ext.push(&ext);
            let path = PathBuf::from(with_ext);
            if is_executable_file(&path) {
                return Some(path);
            }
        }
        if is_executable_file(candidate) {
            return Some(candidate.to_path_buf());
        }
        None
    }
    #[cfg(not(windows))]
    {
        is_executable_file(candidate).then(|| candidate.to_path_buf())
    }
}

#[cfg(windows)]
fn windows_pathext() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
    let mut exts: Vec<String> = raw
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with('.') {
                s.to_string()
            } else {
                format!(".{s}")
            }
        })
        .collect();
    if exts.is_empty() {
        exts = vec![".EXE".into(), ".CMD".into(), ".BAT".into(), ".COM".into()];
    }
    exts
}

#[allow(clippy::needless_bool)]
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

struct LocalChildState {
    child: Option<Child>,
    exit_code: Option<Option<i32>>,
}

struct LocalStdioControl {
    pid: u32,
    stdin: Mutex<Option<ChildStdin>>,
    state: Arc<(Mutex<LocalChildState>, Condvar)>,
}

impl StdioProcessControl for LocalStdioControl {
    fn write_stdin(&self, bytes: &[u8]) -> io::Result<()> {
        let mut slot = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        let stdin = slot.as_mut().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "stdio process stdin is closed")
        })?;
        stdin.write_all(bytes)?;
        stdin.flush()
    }

    fn close_stdin(&self) -> io::Result<()> {
        self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        Ok(())
    }

    fn kill(&self) -> io::Result<()> {
        self.stdin.lock().unwrap_or_else(|e| e.into_inner()).take();
        let (lock, cv) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut child) = guard.child.take() {
            let _ = child.kill();
            let status = child.wait().ok();
            guard.exit_code = Some(status.and_then(|s| s.code()));
            cv.notify_all();
        }
        Ok(())
    }

    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }
}

/// Spawn a controlled local child process with piped stdin/stdout/stderr,
/// bounded output backpressure, and guaranteed kill+reap on close or drop.
pub(crate) fn spawn_local_stdio(spec: StdioProcessSpec) -> io::Result<StdioProcessHandle> {
    if spec.program.trim().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "stdio process program cannot be empty",
        ));
    }

    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(cwd) = &spec.cwd {
        command.current_dir(cwd);
    }
    for (k, v) in &spec.env {
        command.env(k, v);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // CREATE_NO_WINDOW: a stdio child process is a pipe, not a console.
        command.creation_flags(0x0800_0000);
    }

    let mut child = command.spawn()?;
    let pid = child.id();
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let state = Arc::new((
        Mutex::new(LocalChildState {
            child: Some(child),
            exit_code: None,
        }),
        Condvar::new(),
    ));
    let control = Arc::new(LocalStdioControl {
        pid,
        stdin: Mutex::new(stdin),
        state: Arc::clone(&state),
    });

    let (tx, rx) = smol::channel::bounded(STDIO_EVENT_CHANNEL_CAP);
    let chunk_size = crate::daemon::control::STDIO_CHUNK_BYTES;

    let out_thread = stdout.map(|mut reader| {
        let tx = tx.clone();
        std::thread::Builder::new()
            .name("lyrel-host-stdio-out".into())
            .spawn(move || {
                let mut buf = vec![0u8; chunk_size];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx
                                .send_blocking(StdioProcessEvent::Stdout(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            })
            .ok()
    });

    let err_thread = stderr.map(|mut reader| {
        let tx = tx.clone();
        std::thread::Builder::new()
            .name("lyrel-host-stdio-err".into())
            .spawn(move || {
                let mut buf = vec![0u8; chunk_size];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if tx
                                .send_blocking(StdioProcessEvent::Stderr(buf[..n].to_vec()))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            })
            .ok()
    });

    let wait_state = Arc::clone(&state);
    let wait_tx = tx;
    let _ = std::thread::Builder::new()
        .name("lyrel-host-stdio-wait".into())
        .spawn(move || {
            if let Some(Some(handle)) = out_thread {
                let _ = handle.join();
            }
            if let Some(Some(handle)) = err_thread {
                let _ = handle.join();
            }
            let code = {
                let (lock, cv) = &*wait_state;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(code) = guard.exit_code {
                        break code;
                    }
                    let Some(child) = guard.child.as_mut() else {
                        break None;
                    };
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            let code = status.code();
                            guard.child = None;
                            guard.exit_code = Some(code);
                            cv.notify_all();
                            break code;
                        }
                        Ok(None) => {
                            let (g, _) = cv
                                .wait_timeout(guard, Duration::from_millis(10))
                                .unwrap_or_else(|e| e.into_inner());
                            guard = g;
                        }
                        Err(_) => {
                            guard.child = None;
                            guard.exit_code = Some(None);
                            cv.notify_all();
                            break None;
                        }
                    }
                }
            };
            let _ = wait_tx.send_blocking(StdioProcessEvent::Exited { code });
        });

    Ok(StdioProcessHandle::new(rx, control))
}
