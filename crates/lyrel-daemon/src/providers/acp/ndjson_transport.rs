//! Bounded NDJSON stdio JSON-RPC transport for ACP agents.

use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::agents::{AgentProviderError, LaunchWrap};
use crate::managed_processes::ManagedProcessLedger;

/// ACP protocol version advertised during `initialize`.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

/// Default hard cap for a single ndjson line (`32 MiB`).
pub const DEFAULT_ACP_MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

/// Default timeout for ACP control requests (`30s`).
pub const DEFAULT_ACP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default per-terminal output buffer cap (`1 MiB`).
pub const DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT: usize = 1024 * 1024;

/// Maximum stderr tail bytes retained for diagnostic errors (`16 KiB`).
pub(super) const MAX_STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Maximum prefix bytes kept when a line overflows `max_line_bytes`, used solely to extract
/// a JSON-RPC `"id"` field so only the affected request fails.
pub(super) const OVERFLOW_PREFIX_BYTES: usize = 1024;

// ── Shared bounded ndjson reader (reused by muse_msp) ────────────────────────

/// Outcome of reading one newline-delimited frame with a strict byte bound.
pub(crate) enum BoundedLine {
    /// Complete line (excluding trailing `\n` / optional `\r`).
    Line(Vec<u8>),
    /// Line exceeded `max_bytes`; remainder until `\n`/EOF was discarded.
    Overflow { prefix: Vec<u8> },
    /// Clean EOF with zero bytes read.
    Eof,
}

/// Reads a single `\n`-terminated frame without allocating more than `max_bytes + chunk`.
pub(crate) async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> std::io::Result<BoundedLine> {
    let mut buf = Vec::new();
    let mut overflow_prefix = Vec::new();
    let mut overflowing = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if overflowing {
                return Ok(BoundedLine::Overflow {
                    prefix: overflow_prefix,
                });
            }
            if buf.is_empty() {
                return Ok(BoundedLine::Eof);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(BoundedLine::Line(buf));
        }

        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if overflowing {
                reader.consume(pos + 1);
                return Ok(BoundedLine::Overflow {
                    prefix: overflow_prefix,
                });
            }
            let slice = &available[..pos];
            if buf.len().saturating_add(slice.len()) > max_bytes {
                overflow_prefix.extend_from_slice(&buf[..buf.len().min(OVERFLOW_PREFIX_BYTES)]);
                if overflow_prefix.len() < OVERFLOW_PREFIX_BYTES {
                    let take = (OVERFLOW_PREFIX_BYTES - overflow_prefix.len()).min(slice.len());
                    overflow_prefix.extend_from_slice(&slice[..take]);
                }
                reader.consume(pos + 1);
                return Ok(BoundedLine::Overflow {
                    prefix: overflow_prefix,
                });
            }
            buf.extend_from_slice(slice);
            reader.consume(pos + 1);
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(BoundedLine::Line(buf));
        }

        let len = available.len();
        if !overflowing {
            if buf.len().saturating_add(len) > max_bytes {
                overflowing = true;
                overflow_prefix.extend_from_slice(&buf[..buf.len().min(OVERFLOW_PREFIX_BYTES)]);
                if overflow_prefix.len() < OVERFLOW_PREFIX_BYTES {
                    let take = (OVERFLOW_PREFIX_BYTES - overflow_prefix.len()).min(len);
                    overflow_prefix.extend_from_slice(&available[..take]);
                }
                buf.clear();
                buf.shrink_to_fit();
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

/// Best-effort extraction of a JSON-RPC `"id"` from an oversized line prefix.
pub(crate) fn extract_jsonrpc_id_from_prefix(prefix: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(prefix).ok()?;
    let idx = text.find("\"id\"")?;
    let rest = text[idx + 4..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    if let Some(after_quote) = rest.strip_prefix('"') {
        let end = after_quote.find('"')?;
        Some(after_quote[..end].to_owned())
    } else {
        let end = rest
            .find(|c: char| !c.is_ascii_digit() && c != '-')
            .unwrap_or(rest.len());
        let token = &rest[..end];
        if token.is_empty() {
            None
        } else {
            Some(token.to_owned())
        }
    }
}

/// Incoming JSON-RPC server->client message routed by [`NdjsonRpcTransport`].
pub(crate) enum IncomingRpcMessage {
    Notification {
        method: String,
        params: Value,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    LineOverflow {
        extracted_id: Option<String>,
    },
    Closed,
}

type PendingRpcMap =
    Arc<Mutex<HashMap<String, oneshot::Sender<Result<Value, AgentProviderError>>>>>;

/// Shared ndjson stdio JSON-RPC 2.0 transport with `ManagedProcessLedger` tracking.
pub(crate) struct NdjsonRpcTransport {
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    pending: PendingRpcMap,
    next_id: AtomicU64,
    child: Arc<tokio::sync::Mutex<Option<Child>>>,
    ledger: Option<Arc<ManagedProcessLedger>>,
    ledger_record_id: Mutex<Option<String>>,
    closed: AtomicBool,
    pid: Option<u32>,
}

impl NdjsonRpcTransport {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn spawn(
        provider_id: &str,
        role_kind: &str,
        program: &str,
        args: &[String],
        cwd: Option<&str>,
        env: &BTreeMap<String, String>,
        launch_wrap: Option<&LaunchWrap>,
        ledger: Option<Arc<ManagedProcessLedger>>,
        max_line_bytes: usize,
        incoming_tx: mpsc::UnboundedSender<IncomingRpcMessage>,
    ) -> Result<Arc<Self>, AgentProviderError> {
        let (final_program, final_args, final_env) = match launch_wrap {
            Some(wrap) => wrap.wrap(program, args, env),
            None => (program.to_owned(), args.to_vec(), env.clone()),
        };

        let mut cmd = Command::new(&final_program);
        cmd.args(&final_args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.current_dir(dir);
        }
        if !final_env.is_empty() {
            cmd.envs(&final_env);
        }

        let mut child = cmd.spawn().map_err(|err| AgentProviderError::Other {
            code: "provider_spawn_failed",
            message: format!("Failed to spawn '{final_program}': {err}"),
        })?;
        let pid = child.id();

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| AgentProviderError::Other {
                code: "provider_stdio_unavailable",
                message: "Spawned provider process is missing stdin pipe".to_owned(),
            })?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentProviderError::Other {
                code: "provider_stdio_unavailable",
                message: "Spawned provider process is missing stdout pipe".to_owned(),
            })?;
        let stderr = child.stderr.take();

        // Register long-lived spawned process immediately in ManagedProcessLedger.
        let ledger_record_id = match (ledger.as_ref(), pid) {
            (Some(l), Some(os_pid)) => l
                .register_helper(provider_id, role_kind, os_pid, &final_program, &final_args)
                .ok()
                .map(|rec| rec.id),
            _ => None,
        };

        let pending: PendingRpcMap = Arc::new(Mutex::new(HashMap::new()));
        let stderr_tail = Arc::new(Mutex::new(String::new()));

        if let Some(mut err_stream) = stderr {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                loop {
                    match err_stream.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let chunk = String::from_utf8_lossy(&buf[..n]);
                            let mut guard = tail.lock().unwrap_or_else(|e| e.into_inner());
                            guard.push_str(&chunk);
                            if guard.len() > MAX_STDERR_TAIL_BYTES {
                                let drop_len = guard.len() - MAX_STDERR_TAIL_BYTES;
                                let mut cut = drop_len;
                                while cut < guard.len() && !guard.is_char_boundary(cut) {
                                    cut += 1;
                                }
                                guard.drain(..cut);
                            }
                        }
                    }
                }
            });
        }

        let pending_reader = Arc::clone(&pending);
        let tail_reader = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_bounded_line(&mut reader, max_line_bytes).await {
                    Ok(BoundedLine::Eof) => break,
                    Ok(BoundedLine::Overflow { prefix }) => {
                        let extracted = extract_jsonrpc_id_from_prefix(&prefix);
                        if let Some(ref id_key) = extracted {
                            let waiter = pending_reader
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .remove(id_key);
                            if let Some(tx) = waiter {
                                let _ = tx.send(Err(AgentProviderError::Other {
                                    code: "rpc_line_too_large",
                                    message: format!(
                                        "Provider response exceeded {max_line_bytes} byte limit"
                                    ),
                                }));
                                continue;
                            }
                        }
                        let _ = incoming_tx.send(IncomingRpcMessage::LineOverflow {
                            extracted_id: extracted,
                        });
                    }
                    Ok(BoundedLine::Line(line)) => {
                        let trimmed = line.trim_ascii();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(value) = serde_json::from_slice::<Value>(trimmed) else {
                            continue;
                        };
                        let method = value
                            .get("method")
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned);
                        let id_val = value.get("id").cloned().filter(|v| !v.is_null());

                        match (method, id_val) {
                            (Some(m), Some(id)) => {
                                let params = value.get("params").cloned().unwrap_or(Value::Null);
                                let _ = incoming_tx.send(IncomingRpcMessage::Request {
                                    id,
                                    method: m,
                                    params,
                                });
                            }
                            (Some(m), None) => {
                                let params = value.get("params").cloned().unwrap_or(Value::Null);
                                let _ = incoming_tx
                                    .send(IncomingRpcMessage::Notification { method: m, params });
                            }
                            (None, Some(id)) => {
                                let key = id_key(&id);
                                let waiter = pending_reader
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&key);
                                if let Some(tx) = waiter {
                                    if let Some(err_obj) = value.get("error") {
                                        let code = err_obj
                                            .get("code")
                                            .and_then(Value::as_i64)
                                            .unwrap_or(-32000);
                                        let msg = err_obj
                                            .get("message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("unknown JSON-RPC error")
                                            .to_owned();
                                        let _ = tx.send(Err(AgentProviderError::Other {
                                            code: "provider_rpc_error",
                                            message: format!("RPC error {code}: {msg}"),
                                        }));
                                    } else {
                                        let result =
                                            value.get("result").cloned().unwrap_or(Value::Null);
                                        let _ = tx.send(Ok(result));
                                    }
                                }
                            }
                            (None, None) => {}
                        }
                    }
                    Err(_) => break,
                }
            }

            let tail = tail_reader
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            let waiters: Vec<_> = pending_reader
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain()
                .map(|(_, tx)| tx)
                .collect();
            let msg = if tail.trim().is_empty() {
                "Provider process closed stdout unexpectedly".to_owned()
            } else {
                format!("Provider process closed stdout: {}", tail.trim())
            };
            for tx in waiters {
                let _ = tx.send(Err(AgentProviderError::Other {
                    code: "provider_process_closed",
                    message: msg.clone(),
                }));
            }
            let _ = incoming_tx.send(IncomingRpcMessage::Closed);
        });

        Ok(Arc::new(Self {
            stdin: Arc::new(tokio::sync::Mutex::new(stdin)),
            pending,
            next_id: AtomicU64::new(1),
            child: Arc::new(tokio::sync::Mutex::new(Some(child))),
            ledger,
            ledger_record_id: Mutex::new(ledger_record_id),
            closed: AtomicBool::new(false),
            pid,
        }))
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub(crate) fn ledger_record_id(&self) -> Option<String> {
        self.ledger_record_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) async fn send_raw(&self, payload: &Value) -> Result<(), AgentProviderError> {
        let mut bytes = serde_json::to_vec(payload).map_err(|err| AgentProviderError::Other {
            code: "rpc_encode_failed",
            message: err.to_string(),
        })?;
        bytes.push(b'\n');
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(&bytes)
            .await
            .map_err(|err| AgentProviderError::Other {
                code: "provider_write_failed",
                message: err.to_string(),
            })?;
        stdin
            .flush()
            .await
            .map_err(|err| AgentProviderError::Other {
                code: "provider_write_failed",
                message: err.to_string(),
            })?;
        Ok(())
    }

    pub(crate) async fn notify(
        &self,
        method: &str,
        params: Value,
    ) -> Result<(), AgentProviderError> {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }

    pub(crate) async fn respond_result(
        &self,
        id: Value,
        result: Value,
    ) -> Result<(), AgentProviderError> {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
        .await
    }

    pub(crate) async fn respond_error(
        &self,
        id: Value,
        code: i64,
        message: &str,
    ) -> Result<(), AgentProviderError> {
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message,
            }
        }))
        .await
    }

    pub(crate) async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        cancel: CancellationToken,
    ) -> Result<Value, AgentProviderError> {
        let numeric_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let key = numeric_id.to_string();
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), tx);

        let frame = json!({
            "jsonrpc": "2.0",
            "id": numeric_id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.send_raw(&frame).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            return Err(err);
        }

        let wait_fut = async {
            match timeout {
                Some(dur) => tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(AgentProviderError::Cancelled),
                    _ = tokio::time::sleep(dur) => Err(AgentProviderError::Other {
                        code: "provider_rpc_timeout",
                        message: format!("RPC '{method}' timed out after {dur:?}"),
                    }),
                    res = rx => res.map_err(|_| AgentProviderError::Other {
                        code: "provider_process_closed",
                        message: format!("RPC '{method}' aborted: channel closed"),
                    })?,
                },
                None => tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(AgentProviderError::Cancelled),
                    res = rx => res.map_err(|_| AgentProviderError::Other {
                        code: "provider_process_closed",
                        message: format!("RPC '{method}' aborted: channel closed"),
                    })?,
                },
            }
        };

        let result = wait_fut.await;
        if result.is_err() {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        result
    }

    pub(crate) async fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        {
            let mut stdin = self.stdin.lock().await;
            let _ = stdin.shutdown().await;
        }
        let mut child_guard = self.child.lock().await;
        if let Some(mut child) = child_guard.take() {
            let exited = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
            if exited.is_err() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
        let rec_id = self
            .ledger_record_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let (Some(ledger), Some(id)) = (self.ledger.as_ref(), rec_id) {
            let _ = ledger.remove(&id);
        }
    }
}

impl Drop for NdjsonRpcTransport {
    fn drop(&mut self) {
        if let (Some(ledger), Some(id)) = (
            self.ledger.as_ref(),
            self.ledger_record_id
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take(),
        ) {
            let _ = ledger.remove(&id);
        }
    }
}

pub(crate) fn id_key(id: &Value) -> String {
    match id {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

// ── ACP Permission ordering & safety invariant ───────────────────────────────
