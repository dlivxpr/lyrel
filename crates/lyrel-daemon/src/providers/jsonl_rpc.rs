//! Shared pure-Rust line-delimited JSONL stdio RPC subprocess transport.
//!
//! Enforces `shell: false`, separates bounded control-plane timeouts (`30s`–`60s` default)
//! from unbounded long-turn prompt streaming, supports configurable graceful signal scope
//! (`SingleProcess` vs `ProcessGroup`), and optionally registers spawned PIDs in
//! [`ManagedProcessLedger`] immediately after spawn.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Mutex as AsyncMutex, broadcast, oneshot};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::agent_types::LaunchWrap;
use crate::managed_processes::ManagedProcessLedger;

/// Default bounded control-plane RPC timeout (`45s`, within the `30s`–`60s` contract).
pub const DEFAULT_CONTROL_TIMEOUT: Duration = Duration::from_secs(45);

/// Minimum recommended control-plane timeout (`30s`).
pub const CONTROL_TIMEOUT_MIN: Duration = Duration::from_secs(30);

/// Maximum recommended control-plane timeout (`60s`).
pub const CONTROL_TIMEOUT_MAX: Duration = Duration::from_secs(60);

/// Default graceful shutdown wait before escalating to force kill (`2s`).
pub const DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(2);

/// Default force kill wait after escalation (`1s`).
pub const DEFAULT_FORCE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

/// Default maximum bytes accepted for one JSONL stdout line (`16 MiB`).
pub const DEFAULT_MAX_LINE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum stderr tail bytes retained for diagnostics (`16 KiB`).
const MAX_STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Event broadcast channel capacity for incoming JSONL messages.
const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// Controls whether graceful/force shutdown signals target only the spawned PID or its process
/// group.
///
/// Unwrapped **OMP** sessions MUST use [`GracefulSignalScope::SingleProcess`] to avoid killing
/// a shared per-user OMP daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GracefulSignalScope {
    /// Signal only the direct child PID.
    #[default]
    SingleProcess,
    /// Spawn in a dedicated process group and signal the entire group on shutdown.
    ProcessGroup,
}

/// Optional [`ManagedProcessLedger`] registration performed immediately after spawn.
#[derive(Clone)]
pub struct LedgerRegistration {
    pub ledger: Arc<ManagedProcessLedger>,
    pub provider: String,
    pub kind: String,
}

/// Configuration for spawning a [`JsonlRpcProcess`].
#[derive(Clone)]
pub struct JsonlRpcConfig {
    /// Executable path or command name (`shell: false`).
    pub program: String,
    /// Verbatim command-line arguments passed without a shell.
    pub args: Vec<String>,
    /// Optional working directory.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables merged onto the child environment.
    pub env: BTreeMap<String, String>,
    /// Environment variable keys stripped from the child environment.
    pub remove_env: Vec<String>,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
    /// Timeout applied to control-plane RPC calls (default `45s`).
    pub control_timeout: Duration,
    /// Wait window after stdin EOF / graceful signal before force kill (default `2s`).
    pub graceful_shutdown_timeout: Duration,
    /// Wait window after force kill (default `1s`).
    pub force_shutdown_timeout: Duration,
    /// Whether shutdown signals target only the child PID or its process group.
    pub graceful_signal_scope: GracefulSignalScope,
    /// Maximum byte length allowed for one stdout JSONL line (default `16 MiB`).
    pub max_line_bytes: usize,
    /// Optional immediate [`ManagedProcessLedger`] registration for crash recovery.
    pub ledger_registration: Option<LedgerRegistration>,
}

impl std::fmt::Debug for JsonlRpcConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JsonlRpcConfig")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("cwd", &self.cwd)
            .field("control_timeout", &self.control_timeout)
            .field("graceful_signal_scope", &self.graceful_signal_scope)
            .field("max_line_bytes", &self.max_line_bytes)
            .field("has_launch_wrap", &self.launch_wrap.is_some())
            .field("has_ledger", &self.ledger_registration.is_some())
            .finish()
    }
}

impl JsonlRpcConfig {
    /// Creates a config with safe defaults (`45s` control timeout, `SingleProcess` scope).
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            cwd: None,
            env: BTreeMap::new(),
            remove_env: Vec::new(),
            launch_wrap: None,
            control_timeout: DEFAULT_CONTROL_TIMEOUT,
            graceful_shutdown_timeout: DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT,
            force_shutdown_timeout: DEFAULT_FORCE_SHUTDOWN_TIMEOUT,
            graceful_signal_scope: GracefulSignalScope::SingleProcess,
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            ledger_registration: None,
        }
    }
}

/// Errors produced by [`JsonlRpcProcess`].
#[derive(Debug, Clone, Error)]
pub enum JsonlRpcError {
    #[error("Failed to spawn JSONL RPC process '{program}': {message}")]
    SpawnFailed { program: String, message: String },
    #[error("JSONL RPC control request '{request_id}' timed out after {timeout_ms}ms")]
    Timeout { request_id: String, timeout_ms: u64 },
    #[error("JSONL RPC stdout line exceeded {limit} bytes")]
    LineTooLong { limit: usize },
    #[error("JSONL RPC process exited (exit_code={exit_code:?}): {stderr}")]
    ProcessExited {
        exit_code: Option<i32>,
        stderr: String,
    },
    #[error("JSONL RPC protocol error: {0}")]
    ProtocolError(String),
    #[error("JSONL RPC I/O error: {0}")]
    IoError(String),
    #[error("JSONL RPC remote error: {0}")]
    RemoteError(String),
}

impl JsonlRpcError {
    /// Stable machine-readable error code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::SpawnFailed { .. } => "jsonl_rpc_spawn_failed",
            Self::Timeout { .. } => "jsonl_rpc_timeout",
            Self::LineTooLong { .. } => "jsonl_rpc_line_too_long",
            Self::ProcessExited { .. } => "jsonl_rpc_process_exited",
            Self::ProtocolError(_) => "jsonl_rpc_protocol_error",
            Self::IoError(_) => "jsonl_rpc_io_error",
            Self::RemoteError(_) => "jsonl_rpc_remote_error",
        }
    }
}

/// Stream event emitted by the background stdout reader task.
#[derive(Debug, Clone)]
pub enum JsonlRpcEvent {
    /// Parsed JSON object/value that was not consumed by an outbound request waiter.
    Message(Value),
    /// A stdout line failed UTF-8 or JSON parsing.
    ParseError { raw_preview: String, error: String },
    /// A stdout line exceeded [`JsonlRpcConfig::max_line_bytes`].
    LineTooLong { limit: usize },
    /// Child stdout closed and process exited.
    Exited {
        exit_code: Option<i32>,
        stderr_tail: String,
    },
}

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, JsonlRpcError>>>>>;

/// Reusable pure-Rust line-delimited JSONL stdio subprocess transport.
pub struct JsonlRpcProcess {
    pid: u32,
    control_timeout: Duration,
    graceful_shutdown_timeout: Duration,
    force_shutdown_timeout: Duration,
    graceful_signal_scope: GracefulSignalScope,
    stdin: Arc<AsyncMutex<Option<ChildStdin>>>,
    child: Arc<AsyncMutex<Option<Child>>>,
    pending: PendingMap,
    events: broadcast::Sender<JsonlRpcEvent>,
    alive: Arc<AtomicBool>,
    shutting_down: AtomicBool,
    next_id: AtomicU64,
    stderr_tail: Arc<Mutex<String>>,
    ledger_entry: Option<(Arc<ManagedProcessLedger>, String)>,
    reader_task: Mutex<Option<JoinHandle<()>>>,
    stderr_task: Mutex<Option<JoinHandle<()>>>,
}

impl JsonlRpcProcess {
    /// Spawns a child process strictly with `shell: false` and starts line-delimited reader tasks.
    pub async fn spawn(config: JsonlRpcConfig) -> Result<Self, JsonlRpcError> {
        let (program, args, env) = match &config.launch_wrap {
            Some(wrap) => wrap.wrap(&config.program, &config.args, &config.env),
            None => (
                config.program.clone(),
                config.args.clone(),
                config.env.clone(),
            ),
        };

        let mut cmd = Command::new(&program);
        cmd.args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(false);

        if let Some(ref cwd) = config.cwd {
            cmd.current_dir(cwd);
        }
        for key in &config.remove_env {
            cmd.env_remove(key);
        }
        for (k, v) in &env {
            cmd.env(k, v);
        }

        configure_process_spawn(&mut cmd, config.graceful_signal_scope);

        let mut child = cmd.spawn().map_err(|err| JsonlRpcError::SpawnFailed {
            program: program.clone(),
            message: err.to_string(),
        })?;
        let pid = child.id().ok_or_else(|| JsonlRpcError::SpawnFailed {
            program: program.clone(),
            message: "spawned process returned no OS PID".to_owned(),
        })?;

        let ledger_entry = if let Some(ref reg) = config.ledger_registration {
            let record = reg
                .ledger
                .register_helper(&reg.provider, &reg.kind, pid, &program, &args)
                .map_err(|err| JsonlRpcError::SpawnFailed {
                    program: program.clone(),
                    message: format!("failed to register helper in ledger: {err}"),
                })?;
            Some((Arc::clone(&reg.ledger), record.id))
        } else {
            None
        };

        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| JsonlRpcError::SpawnFailed {
                program: program.clone(),
                message: "stdout pipe unavailable".to_owned(),
            })?;
        let stderr = child.stderr.take();

        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(AtomicBool::new(true));
        let stderr_tail = Arc::new(Mutex::new(String::new()));

        let stderr_task = stderr.map(|err_pipe| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut reader = err_pipe;
                let mut buf = [0u8; 4096];
                while let Ok(n) = reader.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let chunk = String::from_utf8_lossy(&buf[..n]);
                    let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                    guard.push_str(&chunk);
                    if guard.len() > MAX_STDERR_TAIL_BYTES {
                        let drain = guard.len() - MAX_STDERR_TAIL_BYTES;
                        let mut cut = drain;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            })
        });

        let reader_pending = Arc::clone(&pending);
        let reader_events = events.clone();
        let reader_alive = Arc::clone(&alive);
        let reader_stderr = Arc::clone(&stderr_tail);
        let max_line_bytes = config.max_line_bytes.max(1024);

        let reader_task = tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_bounded_line(&mut reader, max_line_bytes).await {
                    Ok(BoundedLine::Eof) => break,
                    Ok(BoundedLine::Line(bytes)) => {
                        let trimmed = trim_line_bytes(&bytes);
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_slice::<Value>(trimmed) {
                            Ok(val) => {
                                if let Some(req_id) = match_response_id(&val) {
                                    let waiter = reader_pending
                                        .lock()
                                        .unwrap_or_else(|e| e.into_inner())
                                        .remove(&req_id);
                                    if let Some(tx) = waiter {
                                        let _ = tx.send(Ok(val));
                                        continue;
                                    }
                                }
                                let _ = reader_events.send(JsonlRpcEvent::Message(val));
                            }
                            Err(err) => {
                                let preview =
                                    String::from_utf8_lossy(&trimmed[..trimmed.len().min(256)])
                                        .into_owned();
                                let _ = reader_events.send(JsonlRpcEvent::ParseError {
                                    raw_preview: preview,
                                    error: err.to_string(),
                                });
                            }
                        }
                    }
                    Ok(BoundedLine::TooLong { prefix }) => {
                        if let Some(req_id) = extract_id_from_prefix(&prefix) {
                            let waiter = reader_pending
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(&req_id);
                            if let Some(tx) = waiter {
                                let _ = tx.send(Err(JsonlRpcError::LineTooLong {
                                    limit: max_line_bytes,
                                }));
                                continue;
                            }
                        }
                        let _ = reader_events.send(JsonlRpcEvent::LineTooLong {
                            limit: max_line_bytes,
                        });
                    }
                    Err(err) => {
                        let mut guard = reader_stderr.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.is_empty() {
                            guard.push('\n');
                        }
                        guard.push_str(&err.to_string());
                        break;
                    }
                }
            }

            reader_alive.store(false, Ordering::SeqCst);
            let tail = reader_stderr
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let err = JsonlRpcError::ProcessExited {
                exit_code: None,
                stderr: tail.clone(),
            };
            let waiters: Vec<_> = reader_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .collect();
            for (_, tx) in waiters {
                let _ = tx.send(Err(err.clone()));
            }
            let _ = reader_events.send(JsonlRpcEvent::Exited {
                exit_code: None,
                stderr_tail: tail,
            });
        });

        Ok(Self {
            pid,
            control_timeout: config.control_timeout,
            graceful_shutdown_timeout: config.graceful_shutdown_timeout,
            force_shutdown_timeout: config.force_shutdown_timeout,
            graceful_signal_scope: config.graceful_signal_scope,
            stdin: Arc::new(AsyncMutex::new(stdin)),
            child: Arc::new(AsyncMutex::new(Some(child))),
            pending,
            events,
            alive,
            shutting_down: AtomicBool::new(false),
            next_id: AtomicU64::new(1),
            stderr_tail,
            ledger_entry,
            reader_task: Mutex::new(Some(reader_task)),
            stderr_task: Mutex::new(stderr_task),
        })
    }

    /// Returns the OS PID of the spawned direct child process.
    pub const fn pid(&self) -> u32 {
        self.pid
    }

    /// Returns the configured control-plane timeout.
    pub const fn control_timeout(&self) -> Duration {
        self.control_timeout
    }

    /// Returns the effective graceful shutdown signal scope.
    pub const fn graceful_signal_scope(&self) -> GracefulSignalScope {
        self.graceful_signal_scope
    }

    /// Returns the registered [`ManagedProcessLedger`] record ID, if registered.
    pub fn ledger_record_id(&self) -> Option<&str> {
        self.ledger_entry.as_ref().map(|(_, id)| id.as_str())
    }

    /// Returns whether the child stdout stream is still open.
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Returns captured stderr tail text.
    pub fn stderr_tail(&self) -> String {
        self.stderr_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Subscribes to incoming JSONL messages and lifecycle events.
    pub fn subscribe(&self) -> broadcast::Receiver<JsonlRpcEvent> {
        self.events.subscribe()
    }

    /// Generates a monotonic request ID (`req-<n>`).
    pub fn next_request_id(&self) -> String {
        let n = self.next_id.fetch_add(1, Ordering::Relaxed);
        format!("req-{n}")
    }

    /// Sends a bounded **control-plane** RPC request using `self.control_timeout`.
    ///
    /// Automatically assigns `"id"` if missing from `payload`.
    pub async fn request(&self, payload: Value) -> Result<Value, JsonlRpcError> {
        self.request_with_timeout(payload, self.control_timeout)
            .await
    }

    /// Sends a bounded **control-plane** RPC request using an explicit `timeout_duration`.
    pub async fn request_with_timeout(
        &self,
        mut payload: Value,
        timeout_duration: Duration,
    ) -> Result<Value, JsonlRpcError> {
        let obj = payload.as_object_mut().ok_or_else(|| {
            JsonlRpcError::ProtocolError("JSONL RPC request payload must be a JSON object".into())
        })?;
        let req_id = match obj.get("id") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => {
                let id = self.next_request_id();
                obj.insert("id".to_owned(), Value::String(id.clone()));
                id
            }
        };

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(req_id.clone(), tx);

        if let Err(err) = self.write_json_line(&payload).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id);
            return Err(err);
        }

        match timeout(timeout_duration, rx).await {
            Ok(Ok(Ok(resp))) => {
                if resp.get("success") == Some(&Value::Bool(false)) {
                    let msg = resp
                        .get("error")
                        .and_then(|e| {
                            e.as_str()
                                .map(ToOwned::to_owned)
                                .or_else(|| Some(e.to_string()))
                        })
                        .unwrap_or_else(|| "remote command failed".to_owned());
                    return Err(JsonlRpcError::RemoteError(msg));
                }
                if let Some(err_obj) = resp.get("error").filter(|v| !v.is_null()) {
                    let msg = err_obj
                        .as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            err_obj
                                .get("message")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned)
                        })
                        .unwrap_or_else(|| err_obj.to_string());
                    return Err(JsonlRpcError::RemoteError(msg));
                }
                Ok(resp)
            }
            Ok(Ok(Err(err))) => Err(err),
            Ok(Err(_)) => Err(JsonlRpcError::ProcessExited {
                exit_code: None,
                stderr: self.stderr_tail(),
            }),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&req_id);
                Err(JsonlRpcError::Timeout {
                    request_id: req_id,
                    timeout_ms: timeout_duration.as_millis() as u64,
                })
            }
        }
    }

    /// Sends a **long-turn / streaming** JSONL message with **no timeout**.
    ///
    /// Callers observe turn progress and completion via [`Self::subscribe`].
    pub async fn send_unbounded(&self, payload: Value) -> Result<(), JsonlRpcError> {
        self.write_json_line(&payload).await
    }

    /// Sends a fire-and-forget notification or UI response JSONL line.
    pub async fn send_notification(&self, payload: Value) -> Result<(), JsonlRpcError> {
        self.write_json_line(&payload).await
    }

    /// Closes stdin without sending termination signals (used for graceful EOF shutdown).
    pub async fn close_stdin(&self) {
        let mut guard = self.stdin.lock().await;
        if let Some(mut stdin) = guard.take() {
            let _ = stdin.shutdown().await;
        }
    }

    /// Gracefully shuts down the subprocess strictly respecting [`GracefulSignalScope`],
    /// removes any [`ManagedProcessLedger`] entry, and joins background reader tasks.
    pub async fn shutdown(&self) {
        if self.shutting_down.swap(true, Ordering::SeqCst) {
            return;
        }

        // 1. Close stdin first to give cooperative processes a clean EOF exit.
        self.close_stdin().await;

        let mut child_opt = self.child.lock().await.take();
        if let Some(ref mut child) = child_opt {
            // Brief cooperative EOF grace before sending SIGTERM / TerminateProcess.
            let coop_wait = self
                .graceful_shutdown_timeout
                .min(Duration::from_millis(250));
            if !wait_child_exit(child, coop_wait).await {
                // 2. Send graceful signal strictly within configured scope.
                send_signal(self.pid, self.graceful_signal_scope, false);
                let remaining = self.graceful_shutdown_timeout.saturating_sub(coop_wait);
                if !wait_child_exit(child, remaining).await {
                    // 3. Escalate to force kill strictly within configured scope.
                    send_signal(self.pid, self.graceful_signal_scope, true);
                    let _ = wait_child_exit(child, self.force_shutdown_timeout).await;
                }
            }
        }

        self.alive.store(false, Ordering::SeqCst);

        // Fail any outstanding waiters immediately.
        let tail = self.stderr_tail();
        let waiters: Vec<_> = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .collect();
        for (_, tx) in waiters {
            let _ = tx.send(Err(JsonlRpcError::ProcessExited {
                exit_code: None,
                stderr: tail.clone(),
            }));
        }

        if let Some(handle) = self
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .stderr_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }

        if let Some((ref ledger, ref record_id)) = self.ledger_entry {
            let _ = ledger.remove(record_id);
        }
    }

    async fn write_json_line(&self, payload: &Value) -> Result<(), JsonlRpcError> {
        let mut encoded = serde_json::to_vec(payload)
            .map_err(|err| JsonlRpcError::ProtocolError(err.to_string()))?;
        encoded.push(b'\n');

        let mut guard = self.stdin.lock().await;
        let stdin = guard.as_mut().ok_or_else(|| JsonlRpcError::ProcessExited {
            exit_code: None,
            stderr: self.stderr_tail(),
        })?;
        stdin
            .write_all(&encoded)
            .await
            .map_err(|err| JsonlRpcError::IoError(err.to_string()))?;
        stdin
            .flush()
            .await
            .map_err(|err| JsonlRpcError::IoError(err.to_string()))?;
        Ok(())
    }
}

impl Drop for JsonlRpcProcess {
    fn drop(&mut self) {
        if let Some(handle) = self
            .reader_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
        if let Some(handle) = self
            .stderr_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }
}

enum BoundedLine {
    Eof,
    Line(Vec<u8>),
    TooLong { prefix: Vec<u8> },
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    let mut out = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if out.is_empty() && !too_long {
                Ok(BoundedLine::Eof)
            } else if too_long {
                Ok(BoundedLine::TooLong { prefix: out })
            } else {
                Ok(BoundedLine::Line(out))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..=pos];
            let chunk_len = chunk.len();
            if !too_long {
                if out.len() + chunk_len > max_bytes {
                    too_long = true;
                    let keep = max_bytes.saturating_sub(out.len()).min(1024);
                    out.extend_from_slice(&chunk[..keep.min(chunk_len)]);
                } else {
                    out.extend_from_slice(chunk);
                }
            }
            reader.consume(chunk_len);
            return if too_long {
                Ok(BoundedLine::TooLong { prefix: out })
            } else {
                Ok(BoundedLine::Line(out))
            };
        }

        let len = available.len();
        if !too_long {
            if out.len() + len > max_bytes {
                too_long = true;
                let keep = 4096usize.min(out.len());
                out.truncate(keep);
                if out.len() < 4096 {
                    let add = (4096 - out.len()).min(len);
                    out.extend_from_slice(&available[..add]);
                }
            } else {
                out.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

fn trim_line_bytes(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b'\n' | b'\r' | b' ' | b'\t') {
        end -= 1;
    }
    let mut start = 0;
    while start < end && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    &bytes[start..end]
}

fn match_response_id(val: &Value) -> Option<String> {
    let obj = val.as_object()?;
    let msg_type = obj.get("type").and_then(Value::as_str);
    // Server-initiated requests share an `id` field but are NOT responses to our requests.
    if matches!(
        msg_type,
        Some("extension_ui_request" | "host_tool_call" | "permission_request")
    ) {
        return None;
    }
    let is_response = msg_type == Some("response")
        || (!obj.contains_key("method")
            && (obj.contains_key("result") || obj.contains_key("error")));
    if !is_response {
        return None;
    }
    match obj.get("id")? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn extract_id_from_prefix(prefix: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(prefix);
    let idx = text.find("\"id\"")?;
    let after = text[idx + 4..].trim_start();
    let after = after.strip_prefix(':')?.trim_start();
    if let Some(rest) = after.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some(rest[..end].to_owned());
    }
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

async fn wait_child_exit(child: &mut Child, wait: Duration) -> bool {
    let deadline = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => {
                if Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
            Err(_) => return true,
        }
    }
}

#[cfg(unix)]
fn configure_process_spawn(cmd: &mut Command, scope: GracefulSignalScope) {
    if scope == GracefulSignalScope::ProcessGroup {
        cmd.process_group(0);
    }
}

#[cfg(windows)]
fn configure_process_spawn(cmd: &mut Command, scope: GracefulSignalScope) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let flags = match scope {
        GracefulSignalScope::SingleProcess => CREATE_NO_WINDOW,
        GracefulSignalScope::ProcessGroup => CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP,
    };
    cmd.creation_flags(flags);
}

#[cfg(not(any(unix, windows)))]
fn configure_process_spawn(_cmd: &mut Command, _scope: GracefulSignalScope) {}

#[cfg(unix)]
fn send_signal(pid: u32, scope: GracefulSignalScope, force: bool) {
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    let target: libc::pid_t = match scope {
        GracefulSignalScope::SingleProcess => pid as libc::pid_t,
        GracefulSignalScope::ProcessGroup => -(pid as libc::pid_t),
    };
    // SAFETY: Targets only the spawned child PID (or its dedicated process group created with
    // `process_group(0)`).
    unsafe {
        libc::kill(target, sig);
    }
}

#[cfg(windows)]
fn send_signal(pid: u32, _scope: GracefulSignalScope, force: bool) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    if !force {
        // Stdin EOF was already delivered; wait for cooperative exit before TerminateProcess.
        return;
    }
    // SAFETY: Terminates only the spawned direct child PID after graceful window expired.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if !handle.is_null() {
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn send_signal(_pid: u32, _scope: GracefulSignalScope, _force: bool) {}
