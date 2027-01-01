//! Shared pure-Rust ndjson stdio ACP (Agent Client Protocol) client and provider runtime.
//!
//! Guarantees:
//! - Zero Node.js and `shell: false` on every platform (including Windows).
//! - Bounded ndjson line reading (`DEFAULT_ACP_MAX_LINE_BYTES`) with single-request erroring
//!   on oversized response lines when an `id` prefix can be extracted.
//! - Long-lived spawned processes registered immediately in [`ManagedProcessLedger`] and removed
//!   on clean close.
//! - Ordered permission options preserved verbatim; **multiple `allow`-kind options MUST NEVER
//!   auto-approve**, even under `ToolPolicy { unmatched: Allow }`.
//! - ACP client terminals (`terminal/create`, `terminal/output`, `terminal/wait_for_exit`,
//!   `terminal/kill`, `terminal/release`) and dynamic `configOptions` (`session/set_config_option`).
//! - Default [`CatalogRefreshPolicy::OnDemand`] so ACP providers skip background polling and
//!   persist cross-restart snapshots to disk via `ProviderSnapshotManager`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{Notify, broadcast, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::agent_types::{
    AgentCapabilityFlags, AgentModeDefinition, AgentModelDefinition, AgentPersistenceHandle,
    AgentPromptInput, AgentProviderError, AgentRunResult, AgentSession, AgentSessionConfig,
    AgentSlashCommand, AgentStatus, AgentStreamEvent, AgentThinkingOption, BinaryFingerprint,
    BoxFuture, CatalogRefreshPolicy, ImportableProviderSession, LaunchWrap, OutOfBandCommandResult,
    PermissionOption, PermissionOptionKind, PermissionRequest, PermissionResponse, ProviderCatalog,
    ProviderClient, ProviderInstallationHooks, RewindResult, RewindScope, SteerOptions,
    SteerResult, TaskTrackItem, ToolCallDetail, ToolPolicy, ToolPolicyDecision,
    resolve_binary_on_path, stat_binary_fingerprint,
};
use crate::managed_processes::ManagedProcessLedger;
use crate::provider_installation::CliProviderInstallationHooks;
use crate::providers::omp::merge_session_custom_env_and_args;

/// ACP protocol version advertised during `initialize`.
pub const ACP_PROTOCOL_VERSION: u32 = 1;

/// Default hard cap for a single ndjson line (`32 MiB`).
pub const DEFAULT_ACP_MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

/// Default timeout for ACP control requests (`30s`).
pub const DEFAULT_ACP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Default per-terminal output buffer cap (`1 MiB`).
pub const DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT: usize = 1024 * 1024;

/// Maximum stderr tail bytes retained for diagnostic errors (`16 KiB`).
const MAX_STDERR_TAIL_BYTES: usize = 16 * 1024;

/// Maximum prefix bytes kept when a line overflows `max_line_bytes`, used solely to extract
/// a JSON-RPC `"id"` field so only the affected request fails.
const OVERFLOW_PREFIX_BYTES: usize = 1024;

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

/// Outcome of evaluating [`ToolPolicy`] against ordered ACP permission options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpPermissionDecision {
    /// Exactly one `allow`-kind option exists and policy allows automatic approval.
    AutoAllow { option_id: String },
    /// Policy denies the tool call.
    AutoReject {
        option_id: Option<String>,
        message: String,
    },
    /// Must surface the permission card verbatim to the user (including when multiple `allow`
    /// options exist, even under `ToolPolicy { unmatched: Allow }`).
    PromptUser,
}

/// Parses ACP permission options while strictly preserving wire order verbatim.
pub fn parse_permission_options(raw_options: &[Value]) -> Vec<PermissionOption> {
    let mut out = Vec::with_capacity(raw_options.len());
    for opt in raw_options {
        let Some(option_id) = opt
            .get("optionId")
            .or_else(|| opt.get("option_id"))
            .or_else(|| opt.get("id"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let label = opt
            .get("name")
            .or_else(|| opt.get("label"))
            .and_then(Value::as_str)
            .unwrap_or(option_id)
            .to_owned();
        let kind_raw = opt.get("kind").and_then(Value::as_str).unwrap_or("");
        let kind = match kind_raw {
            "allow_once" | "allowOnce" => PermissionOptionKind::AllowOnce,
            "allow_always" | "allowAlways" => PermissionOptionKind::AllowAlways,
            "reject_once" | "rejectOnce" => PermissionOptionKind::RejectOnce,
            "reject_always" | "rejectAlways" => PermissionOptionKind::RejectAlways,
            _ => PermissionOptionKind::RejectOnce,
        };
        let description = opt
            .get("description")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        out.push(PermissionOption {
            option_id: option_id.to_owned(),
            label,
            kind,
            description,
        });
    }
    out
}

/// Returns the unique `allow`-kind option **if and only if** `options` contains strictly one
/// `allow` option. Returns `None` when zero or multiple `allow` options are present so callers
/// never auto-approve ambiguous choices.
pub fn select_unique_allow_option(options: &[PermissionOption]) -> Option<&PermissionOption> {
    let mut iter = options.iter().filter(|o| o.kind.is_allow());
    let first = iter.next()?;
    if iter.next().is_some() {
        return None;
    }
    Some(first)
}

/// Evaluates whether an ACP permission request can be auto-handled or must prompt the user.
pub fn evaluate_acp_permission(
    policy: &ToolPolicy,
    tool_name: &str,
    options: &[PermissionOption],
) -> AcpPermissionDecision {
    match policy.evaluate(tool_name) {
        Ok(ToolPolicyDecision::Allow) => match select_unique_allow_option(options) {
            Some(opt) => AcpPermissionDecision::AutoAllow {
                option_id: opt.option_id.clone(),
            },
            // Zero OR multiple allow options MUST NEVER auto-allow!
            None => AcpPermissionDecision::PromptUser,
        },
        Ok(ToolPolicyDecision::Deny { message }) => {
            let reject_id = options
                .iter()
                .find(|o| !o.kind.is_allow())
                .map(|o| o.option_id.clone());
            AcpPermissionDecision::AutoReject {
                option_id: reject_id,
                message,
            }
        }
        Ok(ToolPolicyDecision::Ask) => AcpPermissionDecision::PromptUser,
        Err(err) => {
            let reject_id = options
                .iter()
                .find(|o| !o.kind.is_allow())
                .map(|o| o.option_id.clone());
            AcpPermissionDecision::AutoReject {
                option_id: reject_id,
                message: err.to_string(),
            }
        }
    }
}

// ── ACP Dynamic Config Options ───────────────────────────────────────────────

/// One selectable value inside an ACP dynamic configuration option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigSelectOption {
    pub value: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Dynamic ACP configuration option advertised by `session/new`, `session/load`,
/// `session/resume`, or `config_option_update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpConfigOption {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_value: Option<String>,
    #[serde(default)]
    pub options: Vec<AcpConfigSelectOption>,
}

impl AcpConfigOption {
    fn from_value(v: &Value) -> Option<Self> {
        let id = v.get("id").and_then(Value::as_str)?.to_owned();
        let name = v
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let category = v
            .get("category")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let current_value = v
            .get("currentValue")
            .or_else(|| v.get("current_value"))
            .and_then(|val| match val {
                Value::String(s) => Some(s.clone()),
                Value::Bool(b) => Some(b.to_string()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            });
        let mut options = Vec::new();
        if let Some(arr) = v.get("options").and_then(Value::as_array) {
            for item in arr {
                if let Some(nested) = item.get("options").and_then(Value::as_array) {
                    // Support ACP grouped select options.
                    for sub in nested {
                        if let Some(opt) = parse_select_option(sub) {
                            options.push(opt);
                        }
                    }
                } else if let Some(opt) = parse_select_option(item) {
                    options.push(opt);
                }
            }
        }
        Some(Self {
            id,
            name,
            category,
            current_value,
            options,
        })
    }

    fn is_mode(&self) -> bool {
        self.category.as_deref() == Some("mode") || self.id == "mode"
    }

    fn is_model(&self) -> bool {
        self.category.as_deref() == Some("model") || self.id == "model"
    }

    fn is_thought_level(&self) -> bool {
        self.category.as_deref() == Some("thought_level") || self.id == "thought_level"
    }
}

fn parse_select_option(item: &Value) -> Option<AcpConfigSelectOption> {
    let value = item.get("value").and_then(|val| match val {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })?;
    let name = item
        .get("name")
        .or_else(|| item.get("label"))
        .and_then(Value::as_str)
        .unwrap_or(&value)
        .to_owned();
    let description = item
        .get("description")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(AcpConfigSelectOption {
        value,
        name,
        description,
    })
}

fn parse_config_options(value: &Value) -> Vec<AcpConfigOption> {
    value
        .as_array()
        .map(|arr| arr.iter().filter_map(AcpConfigOption::from_value).collect())
        .unwrap_or_default()
}

fn parse_slash_commands(value: &Value) -> Vec<AgentSlashCommand> {
    let Some(arr) = value.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|cmd| {
            let name = cmd.get("name").and_then(Value::as_str)?.to_owned();
            let description = cmd
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let argument_hint = cmd
                .get("input")
                .and_then(|i| i.get("hint"))
                .or_else(|| cmd.get("argumentHint"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let kind = cmd
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("provider")
                .to_owned();
            Some(AgentSlashCommand {
                name,
                description,
                argument_hint,
                kind,
            })
        })
        .collect()
}

// ── ACP Client Terminal Manager ──────────────────────────────────────────────

type TerminalExitStatus = Option<(Option<i32>, Option<String>)>;

struct ManagedTerminal {
    output: Arc<Mutex<(Vec<u8>, bool)>>,
    exit_status: Arc<Mutex<TerminalExitStatus>>,
    exit_notify: Arc<Notify>,
    child: Arc<tokio::sync::Mutex<Option<Child>>>,
    output_limit: usize,
}

#[derive(Default)]
struct AcpTerminalManager {
    terminals: tokio::sync::Mutex<HashMap<String, Arc<ManagedTerminal>>>,
}

impl AcpTerminalManager {
    async fn create(&self, params: &Value, default_cwd: &str) -> Result<Value, String> {
        let command = params
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/create missing 'command'".to_owned())?;
        let args: Vec<String> = params
            .get("args")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let cwd = params
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(default_cwd);
        let output_limit = params
            .get("outputByteLimit")
            .and_then(Value::as_u64)
            .map(|v| (v as usize).min(DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT))
            .unwrap_or(DEFAULT_ACP_TERMINAL_OUTPUT_LIMIT);

        let mut cmd = Command::new(command);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if !cwd.trim().is_empty() {
            cmd.current_dir(cwd);
        }
        if let Some(env_arr) = params.get("env").and_then(Value::as_array) {
            for entry in env_arr {
                if let (Some(name), Some(value)) = (
                    entry.get("name").and_then(Value::as_str),
                    entry.get("value").and_then(Value::as_str),
                ) {
                    cmd.env(name, value);
                }
            }
        } else if let Some(env_obj) = params.get("env").and_then(Value::as_object) {
            for (k, v) in env_obj {
                if let Some(s) = v.as_str() {
                    cmd.env(k, s);
                }
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("failed to spawn terminal command '{command}': {err}"))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let output = Arc::new(Mutex::new((Vec::<u8>::new(), false)));
        let exit_status = Arc::new(Mutex::new(None));
        let exit_notify = Arc::new(Notify::new());
        let child_arc = Arc::new(tokio::sync::Mutex::new(Some(child)));

        for stream in [
            stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
            stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let out = Arc::clone(&output);
            tokio::spawn(async move {
                let mut reader = stream;
                let mut buf = [0u8; 4096];
                loop {
                    match reader.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = out.lock().unwrap_or_else(|e| e.into_inner());
                            guard.0.extend_from_slice(&buf[..n]);
                            if guard.0.len() > output_limit {
                                let excess = guard.0.len() - output_limit;
                                guard.0.drain(..excess);
                                guard.1 = true;
                            }
                        }
                    }
                }
            });
        }

        let child_wait = Arc::clone(&child_arc);
        let status_wait = Arc::clone(&exit_status);
        let notify_wait = Arc::clone(&exit_notify);
        tokio::spawn(async move {
            loop {
                let status_opt = {
                    let mut guard = child_wait.lock().await;
                    match guard.as_mut() {
                        Some(c) => match c.try_wait() {
                            Ok(Some(st)) => {
                                guard.take();
                                Some(st)
                            }
                            Ok(None) => None,
                            Err(_) => {
                                guard.take();
                                None
                            }
                        },
                        None => break,
                    }
                };
                if let Some(st) = status_opt {
                    #[cfg(unix)]
                    let signal = {
                        use std::os::unix::process::ExitStatusExt;
                        st.signal().map(|s| s.to_string())
                    };
                    #[cfg(not(unix))]
                    let signal: Option<String> = None;
                    *status_wait.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some((st.code(), signal));
                    notify_wait.notify_waiters();
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            notify_wait.notify_waiters();
        });

        let terminal_id = format!("term_{}", Uuid::new_v4().simple());
        self.terminals.lock().await.insert(
            terminal_id.clone(),
            Arc::new(ManagedTerminal {
                output,
                exit_status,
                exit_notify,
                child: child_arc,
                output_limit,
            }),
        );
        Ok(json!({ "terminalId": terminal_id }))
    }

    async fn output(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/output missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        let (raw, truncated) = {
            let guard = term.output.lock().unwrap_or_else(|e| e.into_inner());
            let slice = if guard.0.len() > term.output_limit {
                &guard.0[guard.0.len() - term.output_limit..]
            } else {
                &guard.0[..]
            };
            (String::from_utf8_lossy(slice).into_owned(), guard.1)
        };
        let exit_status = term
            .exit_status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(|(code, signal)| json!({ "exitCode": code, "signal": signal }));
        let mut resp = json!({
            "output": raw,
            "truncated": truncated,
        });
        if let Some(st) = exit_status {
            resp["exitStatus"] = st;
        }
        Ok(resp)
    }

    async fn wait_for_exit(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/wait_for_exit missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        loop {
            let notified = term.exit_notify.notified();
            if let Some((code, signal)) = term
                .exit_status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
            {
                return Ok(json!({ "exitCode": code, "signal": signal }));
            }
            notified.await;
        }
    }

    async fn kill(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/kill missing 'terminalId'".to_owned())?;
        let term = self
            .terminals
            .lock()
            .await
            .get(tid)
            .cloned()
            .ok_or_else(|| format!("unknown terminalId '{tid}'"))?;
        if let Some(mut child) = term.child.lock().await.take() {
            let _ = child.kill().await;
            let status = child.wait().await.ok();
            #[cfg(unix)]
            let signal = status.as_ref().and_then(|st| {
                use std::os::unix::process::ExitStatusExt;
                st.signal().map(|s| s.to_string())
            });
            #[cfg(not(unix))]
            let signal: Option<String> = None;
            let code = status.and_then(|st| st.code());
            *term.exit_status.lock().unwrap_or_else(|e| e.into_inner()) = Some((code, signal));
            term.exit_notify.notify_waiters();
        }
        Ok(json!({}))
    }

    async fn release(&self, params: &Value) -> Result<Value, String> {
        let tid = params
            .get("terminalId")
            .and_then(Value::as_str)
            .ok_or_else(|| "terminal/release missing 'terminalId'".to_owned())?;
        if let Some(term) = self.terminals.lock().await.remove(tid)
            && let Some(mut child) = term.child.lock().await.take()
        {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        Ok(json!({}))
    }

    async fn close_all(&self) {
        let drained: Vec<_> = self
            .terminals
            .lock()
            .await
            .drain()
            .map(|(_, t)| t)
            .collect();
        for term in drained {
            if let Some(mut child) = term.child.lock().await.take() {
                let _ = child.kill().await;
                let _ = child.wait().await;
            }
        }
    }
}

// ── Provider Spec & Vendor Specialization Hooks ──────────────────────────────

/// Model discovery strategy used by [`AcpProvider::fetch_catalog`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AcpModelDiscoveryMode {
    /// Standard ACP discovery: `initialize` + `session/new`.
    #[default]
    Standard,
    /// Cursor specialization: calls `cursor/list_available_models` directly after `initialize`
    /// without creating a probe session (avoids polluting CLI preference and history).
    CursorListAvailableModels,
    /// Kimi specialization: calls `session/new`, then selects each model and probes its
    /// `thought_level` dynamic config option individually.
    KimiProbeThoughtLevels,
}

/// Declarative specification driving one ACP-compatible provider via [`AcpProvider`].
#[derive(Debug, Clone)]
pub struct AcpProviderSpec {
    pub provider_id: String,
    pub display_name: String,
    pub description: String,
    pub docs_url: Option<String>,
    pub default_mode_id: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Optional env var carrying an isolated credentials directory when provided.
    pub credentials_dir_env: Option<String>,
    /// Optional parent provider ID returned by [`ProviderClient::parent_provider_id`].
    pub parent_provider_id: Option<String>,
    /// Opt-in flag: true when provider must be explicitly configured before becoming available.
    pub requires_configuration: bool,
    /// Set to `true` once the user has explicitly supplied configuration for an opt-in provider.
    pub configured: bool,
    /// True for providers (such as Hoplite) whose catalog is scoped strictly to a workspace `cwd`.
    pub workspace_only_catalog: bool,
    /// True for providers (such as Copilot) requiring an explicit initial model selection RPC.
    pub select_initial_model_explicitly: bool,
    /// Optional wait for the initial slash-command notification during catalog discovery (e.g. Trae `10s`).
    pub initial_commands_wait: Option<Duration>,
    /// Optional extra `clientCapabilities._meta` merged during `initialize` (e.g. Cursor).
    pub client_capability_meta: Option<Value>,
    /// Optional vendor notification name delivering slash commands (e.g. Kiro `_kiro.dev/commands/available`).
    pub extra_commands_notification: Option<String>,
    /// Optional mode ID enabling auto-allow behavior (e.g. Copilot `allow-all`).
    pub auto_allow_mode_id: Option<String>,
    /// Synthetic `"full-access"` mode ID backed by this native ACP mode ID + auto-approve
    /// (e.g. Antigravity `default`, Hermes `ask`).
    pub synthetic_full_access_native_mode: Option<String>,
    /// True when changing models changes available `thought_level` options (Antigravity).
    pub per_model_thinking_options: bool,
    /// Minimum CLI semver required before use (e.g. Antigravity `1.5.1`).
    pub min_version: Option<(u64, u64, u64)>,
    /// Emit SSH sign-in troubleshooting hints when running over SSH (Antigravity).
    pub ssh_auth_hint: bool,
    /// Ignore relayed subagent tool calls matching `<uuid>:<subcall>` (Antigravity).
    pub ignore_relayed_subagent_tool_calls: bool,
    /// Inject `antigravity.systemPrompt.append` metadata on `session/new` & `session/load` when supported.
    pub inject_antigravity_system_prompt_meta: bool,
    /// Defer `session/prompt` turn completion while non-daemon / non-recurring tools remain running.
    pub defer_turn_on_running_tools: bool,
    /// Forward mid-turn `steer_active_turn` as `session/prompt` when the ACP agent steers queued prompts.
    pub steer_pending_prompt: bool,
    /// Split legacy `<model>-<effort>` identifiers into `(model, effort)` on `set_model`.
    pub split_legacy_model_effort: bool,
    /// True when the provider supports the `fast` dynamic option (e.g. Cursor).
    pub supports_fast_option: bool,
    /// Discovery flow used in `fetch_catalog`.
    pub model_discovery_mode: AcpModelDiscoveryMode,
    /// Refresh scheduling policy (defaults to [`CatalogRefreshPolicy::OnDemand`]).
    pub catalog_refresh: CatalogRefreshPolicy,
    /// Base capabilities advertised before live handshake overrides.
    pub default_capabilities: AgentCapabilityFlags,
    /// Bounded ndjson line limit (`DEFAULT_ACP_MAX_LINE_BYTES`).
    pub max_line_bytes: usize,
    /// Default request timeout (`DEFAULT_ACP_REQUEST_TIMEOUT`).
    pub request_timeout: Duration,
    /// True when constructed from a user-supplied custom command (`extends: "acp"`).
    pub is_custom_command: bool,
    /// Optional executable launch wrapper (`shell: false`).
    pub launch_wrap: Option<LaunchWrap>,
}

impl AcpProviderSpec {
    /// Creates a standard ACP specification with safe defaults (`OnDemand` refresh, `shell: false`).
    pub fn new(
        provider_id: impl Into<String>,
        display_name: impl Into<String>,
        command: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            display_name: display_name.into(),
            description: String::new(),
            docs_url: None,
            default_mode_id: None,
            command: command.into(),
            args,
            env: BTreeMap::new(),
            credentials_dir_env: None,
            parent_provider_id: None,
            requires_configuration: false,
            configured: true,
            workspace_only_catalog: false,
            select_initial_model_explicitly: false,
            initial_commands_wait: None,
            client_capability_meta: None,
            extra_commands_notification: None,
            auto_allow_mode_id: None,
            synthetic_full_access_native_mode: None,
            per_model_thinking_options: false,
            min_version: None,
            ssh_auth_hint: false,
            ignore_relayed_subagent_tool_calls: false,
            inject_antigravity_system_prompt_meta: false,
            defer_turn_on_running_tools: false,
            steer_pending_prompt: false,
            split_legacy_model_effort: false,
            supports_fast_option: false,
            model_discovery_mode: AcpModelDiscoveryMode::Standard,
            catalog_refresh: CatalogRefreshPolicy::OnDemand,
            default_capabilities: AgentCapabilityFlags {
                supports_streaming: true,
                supports_session_persistence: true,
                supports_session_listing: false,
                supports_dynamic_modes: true,
                supports_mcp_servers: true,
                supports_reasoning_stream: true,
                supports_tool_invocations: true,
                supports_rewind_conversation: false,
                supports_rewind_files: false,
                supports_rewind_both: false,
                supports_steer: false,
                per_task_stop_affordance: false,
                supports_launch_wrap: true,
            },
            max_line_bytes: DEFAULT_ACP_MAX_LINE_BYTES,
            request_timeout: DEFAULT_ACP_REQUEST_TIMEOUT,
            is_custom_command: false,
            launch_wrap: None,
        }
    }
}

/// Optional runtime configuration passed when constructing [`AcpProvider`].
#[derive(Clone, Default)]
pub struct AcpClientConfig {
    pub ledger: Option<Arc<ManagedProcessLedger>>,
}

// ── Shared AcpProvider implementation ────────────────────────────────────────

/// Shared pure-Rust ACP provider implementation backing core ACP providers, vendor-specialized
/// providers, built-in former plugin providers, and **Custom command providers** (`extends: "acp"`).
pub struct AcpProvider {
    spec: AcpProviderSpec,
    ledger: Option<Arc<ManagedProcessLedger>>,
}

impl AcpProvider {
    pub fn new(spec: AcpProviderSpec, ledger: Option<Arc<ManagedProcessLedger>>) -> Self {
        Self { spec, ledger }
    }

    pub fn spec(&self) -> &AcpProviderSpec {
        &self.spec
    }

    /// Returns true if an opt-in provider has been configured (or if it doesn't require config).
    pub fn is_configured(&self) -> bool {
        !self.spec.requires_configuration || self.spec.configured
    }

    fn effective_env(&self, credentials_dir: Option<&str>) -> BTreeMap<String, String> {
        let mut env = self.spec.env.clone();
        if let (Some(key), Some(dir)) = (
            self.spec.credentials_dir_env.as_deref(),
            credentials_dir.filter(|s| !s.trim().is_empty()),
        ) {
            env.insert(key.to_owned(), dir.to_owned());
        }
        env
    }

    fn is_binary_present(&self) -> bool {
        self.is_configured() && resolve_binary_on_path(&self.spec.command).is_some()
    }

    async fn fetch_catalog_inner(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> Result<ProviderCatalog, AgentProviderError> {
        if !self.is_configured() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: false,
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        // Workspace-only catalogs (e.g. Hoplite) MUST NOT probe globally without a workspace cwd.
        let workspace_cwd = cwd.map(str::trim).filter(|s| !s.is_empty());
        if self.spec.workspace_only_catalog && workspace_cwd.is_none() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: self.is_binary_present(),
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        if !self.is_binary_present() {
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: false,
                capabilities: self.spec.default_capabilities.clone(),
                models: Vec::new(),
                modes: Vec::new(),
                slash_commands: Vec::new(),
                controls: Vec::new(),
            });
        }

        let spawn_cwd = workspace_cwd.filter(|p| std::path::Path::new(p).is_dir());
        let (incoming_tx, mut incoming_rx) = mpsc::unbounded_channel();
        let transport = NdjsonRpcTransport::spawn(
            &self.spec.provider_id,
            "acp-probe",
            &self.spec.command,
            &self.spec.args,
            spawn_cwd,
            &self.spec.env,
            self.spec.launch_wrap.as_ref(),
            self.ledger.clone(),
            self.spec.max_line_bytes,
            incoming_tx,
        )
        .await?;

        let commands_store: Arc<Mutex<Vec<AgentSlashCommand>>> = Arc::new(Mutex::new(Vec::new()));
        let commands_notify = Arc::new(Notify::new());
        let config_options_store: Arc<Mutex<Vec<AcpConfigOption>>> =
            Arc::new(Mutex::new(Vec::new()));
        let extra_notif = self.spec.extra_commands_notification.clone();
        let cmds_task = Arc::clone(&commands_store);
        let notify_task = Arc::clone(&commands_notify);
        let cfg_task = Arc::clone(&config_options_store);
        let pump_handle = tokio::spawn(async move {
            while let Some(msg) = incoming_rx.recv().await {
                match msg {
                    IncomingRpcMessage::Notification { method, params } => {
                        if method == "session/update" {
                            let update = params.get("update").unwrap_or(&params);
                            let kind = update
                                .get("sessionUpdate")
                                .or_else(|| update.get("type"))
                                .and_then(Value::as_str)
                                .unwrap_or("");
                            match kind {
                                "available_commands_update" => {
                                    if let Some(arr) = update.get("availableCommands") {
                                        let parsed = parse_slash_commands(arr);
                                        *cmds_task.lock().unwrap_or_else(|e| e.into_inner()) =
                                            parsed;
                                        notify_task.notify_waiters();
                                    }
                                }
                                "config_option_update" => {
                                    if let Some(arr) = update.get("configOptions") {
                                        let parsed = parse_config_options(arr);
                                        *cfg_task.lock().unwrap_or_else(|e| e.into_inner()) =
                                            parsed;
                                    }
                                }
                                _ => {}
                            }
                        } else if extra_notif.as_deref() == Some(method.as_str()) {
                            let raw_cmds = params.get("commands").unwrap_or(&params);
                            let parsed = parse_slash_commands(raw_cmds);
                            *cmds_task.lock().unwrap_or_else(|e| e.into_inner()) = parsed;
                            notify_task.notify_waiters();
                        }
                    }
                    IncomingRpcMessage::Closed => break,
                    IncomingRpcMessage::Request { .. }
                    | IncomingRpcMessage::LineOverflow { .. } => {}
                }
            }
        });

        let result = self
            .run_discovery(
                &transport,
                workspace_cwd,
                &commands_store,
                &commands_notify,
                &config_options_store,
                cancel,
            )
            .await;

        transport.close().await;
        pump_handle.abort();
        result
    }

    async fn run_discovery(
        &self,
        transport: &Arc<NdjsonRpcTransport>,
        workspace_cwd: Option<&str>,
        commands_store: &Arc<Mutex<Vec<AgentSlashCommand>>>,
        commands_notify: &Arc<Notify>,
        config_options_store: &Arc<Mutex<Vec<AcpConfigOption>>>,
        cancel: CancellationToken,
    ) -> Result<ProviderCatalog, AgentProviderError> {
        let mut client_caps = json!({
            "terminal": true,
            "fs": {
                "readTextFile": false,
                "writeTextFile": false
            }
        });
        if let Some(ref meta) = self.spec.client_capability_meta {
            client_caps["_meta"] = meta.clone();
        }
        let init_res = transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": client_caps,
                    "clientInfo": {
                        "name": "lyrel-daemon",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await?;

        if let Some(min_ver) = self.spec.min_version {
            check_acp_agent_min_version(&self.spec.provider_id, &init_res, min_ver)?;
        }

        let capabilities = merge_agent_capabilities(&self.spec.default_capabilities, &init_res);

        // Cursor specialization: call cursor/list_available_models without calling session/new!
        if self.spec.model_discovery_mode == AcpModelDiscoveryMode::CursorListAvailableModels {
            let resp = transport
                .request(
                    "cursor/list_available_models",
                    json!({}),
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await?;
            let models = parse_models_from_cursor_response(&self.spec.provider_id, &resp);
            let modes = self.decorate_modes(parse_modes_from_value(&resp));
            if let Some(wait) = self.spec.initial_commands_wait {
                wait_for_initial_commands(commands_store, commands_notify, wait, &cancel).await;
            }
            let slash_commands = commands_store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            return Ok(ProviderCatalog {
                provider: self.spec.provider_id.clone(),
                available: true,
                capabilities,
                models,
                modes,
                slash_commands,
                controls: Vec::new(),
            });
        }

        let probe_cwd = workspace_cwd.unwrap_or(".");
        let session_resp = transport
            .request(
                "session/new",
                json!({
                    "cwd": probe_cwd,
                    "mcpServers": [],
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await?;

        let probe_session_id = session_resp
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();

        let initial_config_options = session_resp
            .get("configOptions")
            .map(parse_config_options)
            .unwrap_or_default();
        if !initial_config_options.is_empty() {
            *config_options_store
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = initial_config_options.clone();
        }

        let mut models = parse_models_from_session(
            &self.spec.provider_id,
            &session_resp,
            &initial_config_options,
        );
        let modes = self.decorate_modes(parse_modes_from_session(
            &session_resp,
            &initial_config_options,
        ));

        // Probe per-model thinking levels (Kimi and Antigravity).
        if (self.spec.model_discovery_mode == AcpModelDiscoveryMode::KimiProbeThoughtLevels
            || self.spec.per_model_thinking_options)
            && !probe_session_id.is_empty()
        {
            let model_cfg_id = initial_config_options
                .iter()
                .find(|o| o.is_model())
                .map(|o| o.id.as_str())
                .unwrap_or("model")
                .to_owned();
            for model in &mut models {
                let set_res = if initial_config_options.iter().any(|o| o.is_model()) {
                    transport
                        .request(
                            "session/set_config_option",
                            json!({
                                "sessionId": probe_session_id,
                                "configId": model_cfg_id,
                                "value": model.id,
                            }),
                            Some(self.spec.request_timeout),
                            cancel.clone(),
                        )
                        .await
                } else {
                    transport
                        .request(
                            "session/set_model",
                            json!({
                                "sessionId": probe_session_id,
                                "modelId": model.id,
                            }),
                            Some(self.spec.request_timeout),
                            cancel.clone(),
                        )
                        .await
                };
                let opts = match set_res {
                    Ok(resp) => {
                        let parsed = resp
                            .get("configOptions")
                            .map(parse_config_options)
                            .unwrap_or_else(|| {
                                config_options_store
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .clone()
                            });
                        if !parsed.is_empty() {
                            *config_options_store
                                .lock()
                                .unwrap_or_else(|e| e.into_inner()) = parsed.clone();
                        }
                        parsed
                    }
                    Err(_) => config_options_store
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clone(),
                };
                if let Some(thought) = opts.iter().find(|o| o.is_thought_level()) {
                    model.default_thinking_option_id = thought.current_value.clone();
                    model.thinking_options = thought
                        .options
                        .iter()
                        .map(|opt| AgentThinkingOption {
                            id: opt.value.clone(),
                            label: opt.name.clone(),
                            is_default: thought
                                .current_value
                                .as_deref()
                                .map(|cur| cur == opt.value),
                        })
                        .collect();
                }
            }
        }

        // Trae specialization (and any spec declaring initial_commands_wait): wait up to the
        // configured duration for initial slash commands notification.
        if let Some(wait) = self.spec.initial_commands_wait {
            wait_for_initial_commands(commands_store, commands_notify, wait, &cancel).await;
        }

        let slash_commands = commands_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        Ok(ProviderCatalog {
            provider: self.spec.provider_id.clone(),
            available: true,
            capabilities,
            models,
            modes,
            slash_commands,
            controls: Vec::new(),
        })
    }

    async fn open_session(
        &self,
        resume_handle: Option<AgentPersistenceHandle>,
        config: AgentSessionConfig,
    ) -> Result<Arc<AcpSession>, AgentProviderError> {
        if !self.is_configured() {
            return Err(AgentProviderError::Unavailable(format!(
                "{} requires explicit configuration before use",
                self.spec.provider_id
            )));
        }
        if !self.is_binary_present() {
            return Err(AgentProviderError::Unavailable(format!(
                "{} binary '{}' not found on PATH",
                self.spec.provider_id, self.spec.command
            )));
        }

        let mut env = self.effective_env(config.credentials_dir.as_deref());
        let (custom_env, custom_args) = merge_session_custom_env_and_args(&config);
        env.extend(custom_env);
        let mut spawn_args = self.spec.args.clone();
        spawn_args.extend(custom_args);
        let launch_wrap = config
            .launch_wrap
            .as_ref()
            .or(self.spec.launch_wrap.as_ref());
        let (incoming_tx, mut incoming_rx) = mpsc::unbounded_channel();
        let transport = NdjsonRpcTransport::spawn(
            &self.spec.provider_id,
            "acp",
            &self.spec.command,
            &spawn_args,
            Some(&config.cwd),
            &env,
            launch_wrap,
            self.ledger.clone(),
            self.spec.max_line_bytes,
            incoming_tx,
        )
        .await?;

        let cancel = CancellationToken::new();
        let mut client_caps = json!({
            "terminal": true,
            "fs": {
                "readTextFile": false,
                "writeTextFile": false
            }
        });
        if let Some(ref meta) = self.spec.client_capability_meta {
            client_caps["_meta"] = meta.clone();
        }
        let init_res = match transport
            .request(
                "initialize",
                json!({
                    "protocolVersion": ACP_PROTOCOL_VERSION,
                    "clientCapabilities": client_caps,
                    "clientInfo": {
                        "name": "lyrel-daemon",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
                Some(self.spec.request_timeout),
                cancel.clone(),
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                transport.close().await;
                return Err(err);
            }
        };

        if let Some(min_ver) = self.spec.min_version
            && let Err(err) = check_acp_agent_min_version(&self.spec.provider_id, &init_res, min_ver)
        {
            transport.close().await;
            return Err(err);
        }

        let caps = merge_agent_capabilities(&self.spec.default_capabilities, &init_res);
        let agent_caps = init_res.get("agentCapabilities").unwrap_or(&Value::Null);
        let supports_load = agent_caps
            .get("loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let supports_resume = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));

        let mcp_servers = build_acp_mcp_servers(&config);
        let append_system_prompt = config
            .open_patch
            .as_ref()
            .and_then(|p| p.append_system_prompt.clone())
            .or_else(|| {
                config
                    .provider_options
                    .get("systemPrompt")
                    .or_else(|| config.provider_options.get("system_prompt"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            })
            .filter(|s| !s.trim().is_empty());
        let supports_antigravity_append = self.spec.inject_antigravity_system_prompt_meta
            && init_res
                .get("_meta")
                .and_then(|m| m.get("antigravity"))
                .and_then(|a| a.get("systemPrompt"))
                .and_then(|s| s.get("append"))
                .and_then(Value::as_bool)
                .unwrap_or(self.spec.inject_antigravity_system_prompt_meta);
        let session_meta = if supports_antigravity_append
            && let Some(ref prompt) = append_system_prompt
        {
            Some(json!({
                "antigravity": {
                    "systemPrompt": {
                        "append": prompt,
                    }
                }
            }))
        } else {
            None
        };

        let (session_id, open_resp, open_method) = if let Some(handle) = resume_handle {
            let sid = handle.session_id.clone();
            let method = if supports_resume {
                "session/resume"
            } else if supports_load {
                "session/load"
            } else {
                transport.close().await;
                return Err(AgentProviderError::Unsupported {
                    provider: self.spec.provider_id.clone(),
                    message: "ACP agent advertises neither session/resume nor loadSession"
                        .to_owned(),
                });
            };
            let mut open_params = json!({
                "sessionId": sid,
                "cwd": config.cwd,
                "mcpServers": mcp_servers,
            });
            if method == "session/load"
                && let Some(ref meta) = session_meta
            {
                open_params["_meta"] = meta.clone();
            }
            let resp = match transport
                .request(
                    method,
                    open_params,
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    transport.close().await;
                    return Err(err);
                }
            };
            let returned_sid = resp
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or(&sid)
                .to_owned();
            (returned_sid, resp, method)
        } else {
            let mut new_params = json!({
                "cwd": config.cwd,
                "mcpServers": mcp_servers,
            });
            if let Some(ref meta) = session_meta {
                new_params["_meta"] = meta.clone();
            }
            let resp = match transport
                .request(
                    "session/new",
                    new_params,
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await
            {
                Ok(v) => v,
                Err(err) => {
                    transport.close().await;
                    return Err(err);
                }
            };
            let sid = resp
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| format!("acp_{}", Uuid::new_v4().simple()));
            (sid, resp, "session/new")
        };

        let initial_config_options = open_resp
            .get("configOptions")
            .map(parse_config_options)
            .unwrap_or_default();
        let known_model_ids: Vec<String> =
            parse_models_from_session(&self.spec.provider_id, &open_resp, &initial_config_options)
                .into_iter()
                .map(|m| m.id)
                .collect();
        let initial_model = config.model.clone().or_else(|| {
            open_resp
                .get("models")
                .and_then(|m| m.get("currentModelId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    initial_config_options
                        .iter()
                        .find(|o| o.is_model())
                        .and_then(|o| o.current_value.clone())
                })
        });
        let initial_mode = config.mode.clone().or_else(|| {
            open_resp
                .get("modes")
                .and_then(|m| m.get("currentModeId"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .or_else(|| {
                    initial_config_options
                        .iter()
                        .find(|o| o.is_mode())
                        .and_then(|o| o.current_value.clone())
                })
        });

        let mut buffered_replay = Vec::new();
        if open_method == "session/load" || open_method == "session/resume" {
            while let Ok(msg) = incoming_rx.try_recv() {
                buffered_replay.push(msg);
            }
        }

        let session = AcpSession::new(
            self.spec.clone(),
            session_id,
            open_method.to_owned(),
            config,
            caps,
            transport,
            initial_config_options,
            known_model_ids,
            initial_model,
            initial_mode,
            buffered_replay,
            incoming_rx,
        );

        // Copilot specialization: explicitly select the initial model even if it equals default.
        if self.spec.select_initial_model_explicitly
            && let Some(model_id) = session.current_model()
        {
            let _ = session.set_model(model_id).await;
        } else if let Some(ref requested_model) = session.config.model {
            let _ = session.set_model(requested_model.clone()).await;
        }

        if let Some(ref requested_mode) = session.config.mode {
            let _ = session.set_mode(requested_mode.clone()).await;
        }

        if let Some(ref thinking) = session.config.thinking {
            let _ = session.set_thinking(Some(thinking.clone())).await;
        }

        if !session.config.provider_options.is_empty() {
            let _ = session
                .apply_options(session.config.provider_options.clone())
                .await;
        }

        Ok(session)
    }
}

impl ProviderClient for AcpProvider {
    fn provider_id(&self) -> &str {
        &self.spec.provider_id
    }

    fn label(&self) -> &str {
        &self.spec.display_name
    }

    fn description(&self) -> &str {
        &self.spec.description
    }

    fn docs_url(&self) -> Option<&str> {
        self.spec.docs_url.as_deref()
    }

    fn default_mode_id(&self) -> Option<&str> {
        self.spec.default_mode_id.as_deref()
    }

    fn list_importable_sessions(
        &self,
        cwd: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> BoxFuture<'_, Result<Vec<ImportableProviderSession>, AgentProviderError>> {
        let cwd_filter = cwd.map(ToOwned::to_owned);
        let query_filter = query.map(|q| q.trim().to_ascii_lowercase());
        Box::pin(async move {
            if !self.is_binary_present() {
                return Ok(Vec::new());
            }
            let spawn_cwd = cwd_filter
                .as_deref()
                .filter(|p| std::path::Path::new(p).is_dir());
            let (incoming_tx, _incoming_rx) = mpsc::unbounded_channel();
            let transport = match NdjsonRpcTransport::spawn(
                &self.spec.provider_id,
                "acp-list",
                &self.spec.command,
                &self.spec.args,
                spawn_cwd,
                &self.spec.env,
                self.spec.launch_wrap.as_ref(),
                self.ledger.clone(),
                self.spec.max_line_bytes,
                incoming_tx,
            )
            .await
            {
                Ok(t) => t,
                Err(_) => return Ok(Vec::new()),
            };
            let cancel = CancellationToken::new();
            let init_res = transport
                .request(
                    "initialize",
                    json!({
                        "protocolVersion": ACP_PROTOCOL_VERSION,
                        "clientCapabilities": { "terminal": false, "fs": { "readTextFile": false, "writeTextFile": false } },
                        "clientInfo": { "name": "lyrel-daemon", "version": env!("CARGO_PKG_VERSION") }
                    }),
                    Some(self.spec.request_timeout),
                    cancel.clone(),
                )
                .await;
            let mut out = Vec::new();
            if let Ok(init) = init_res {
                let supports_list = init
                    .get("agentCapabilities")
                    .and_then(|a| a.get("sessionCapabilities"))
                    .and_then(|s| s.get("list"))
                    .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
                if supports_list {
                    let params = match cwd_filter.as_deref() {
                        Some(c) if !c.trim().is_empty() => json!({ "cwd": c }),
                        _ => json!({}),
                    };
                    if let Ok(resp) = transport
                        .request("session/list", params, Some(self.spec.request_timeout), cancel)
                        .await
                        && let Some(items) = resp.get("sessions").and_then(Value::as_array)
                    {
                        for item in items {
                            let Some(sid) = item
                                .get("sessionId")
                                .or_else(|| item.get("id"))
                                .and_then(Value::as_str)
                            else {
                                continue;
                            };
                            let item_cwd = item
                                .get("cwd")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            let title = item
                                .get("title")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned);
                            let last_activity_at = item
                                .get("updatedAt")
                                .or_else(|| item.get("lastActivityAt"))
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_owned();
                            if let Some(ref q) = query_filter
                                && !q.is_empty()
                            {
                                let hay = format!(
                                    "{sid} {} {item_cwd}",
                                    title.as_deref().unwrap_or_default()
                                )
                                .to_ascii_lowercase();
                                if !hay.contains(q) {
                                    continue;
                                }
                            }
                            out.push(ImportableProviderSession {
                                provider_handle_id: sid.to_owned(),
                                cwd: item_cwd,
                                title,
                                first_prompt_preview: None,
                                last_prompt_preview: None,
                                last_activity_at,
                            });
                            if limit > 0 && out.len() >= limit {
                                break;
                            }
                        }
                    }
                }
            }
            transport.close().await;
            Ok(out)
        })
    }

    fn capabilities(&self) -> AgentCapabilityFlags {
        self.spec.default_capabilities.clone()
    }

    fn catalog_refresh(&self) -> CatalogRefreshPolicy {
        self.spec.catalog_refresh
    }

    fn binary_fingerprint(&self) -> Option<BinaryFingerprint> {
        let path = resolve_binary_on_path(&self.spec.command)?;
        stat_binary_fingerprint(&path)
    }

    fn launch_wrap(&self) -> Option<LaunchWrap> {
        self.spec.launch_wrap.clone()
    }

    fn parent_provider_id(&self) -> Option<&str> {
        self.spec.parent_provider_id.as_deref()
    }

    fn installation(&self) -> Option<Arc<dyn ProviderInstallationHooks>> {
        if self.spec.is_custom_command {
            return None;
        }
        Some(Arc::new(CliProviderInstallationHooks {
            provider: self.spec.provider_id.clone(),
            binary: self.spec.command.clone(),
            inspect_args: vec!["--version".to_owned()],
            check_updates_args: vec!["--version".to_owned()],
            update_args: Vec::new(),
            install_method: None,
        }))
    }

    fn is_available(&self) -> BoxFuture<'_, bool> {
        let configured = self.is_configured();
        let command = self.spec.command.clone();
        let min_version = self.spec.min_version;
        Box::pin(async move {
            if !configured {
                return false;
            }
            let Some(path) = resolve_binary_on_path(&command) else {
                return false;
            };
            let Some(min_ver) = min_version else {
                return true;
            };
            check_cached_binary_min_version(&path, min_ver).await
        })
    }

    fn fetch_catalog(
        &self,
        cwd: Option<&str>,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<ProviderCatalog, AgentProviderError>> {
        let cwd_owned = cwd.map(ToOwned::to_owned);
        Box::pin(async move { self.fetch_catalog_inner(cwd_owned.as_deref(), cancel).await })
    }

    fn diagnostic(&self) -> BoxFuture<'_, String> {
        let id = self.spec.provider_id.clone();
        let cmd = self.spec.command.clone();
        let configured = self.is_configured();
        let present = resolve_binary_on_path(&cmd);
        let refresh = self.spec.catalog_refresh;
        let workspace_only = self.spec.workspace_only_catalog;
        let custom = self.spec.is_custom_command;
        Box::pin(async move {
            let ssh_note = if self.spec.ssh_auth_hint && is_ssh_session() {
                " sshHint=Antigravity auth in SSH sessions requires signing in via a local browser or forwarded auth"
            } else {
                ""
            };
            format!(
                "provider={id} transport=acp command={cmd} configured={configured} \
                 binary={} refresh={refresh:?} workspaceOnlyCatalog={workspace_only} \
                 customCommand={custom}{ssh_note}",
                present
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "<missing>".to_owned())
            )
        })
    }

    fn create_session(
        &self,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            let sess = self.open_session(None, config).await?;
            Ok(sess as Arc<dyn AgentSession>)
        })
    }

    fn resume_session(
        &self,
        handle: AgentPersistenceHandle,
        config: AgentSessionConfig,
    ) -> BoxFuture<'_, Result<Arc<dyn AgentSession>, AgentProviderError>> {
        Box::pin(async move {
            let sess = self.open_session(Some(handle), config).await?;
            Ok(sess as Arc<dyn AgentSession>)
        })
    }
}

// ── Live ACP Session ─────────────────────────────────────────────────────────

struct AcpSessionInner {
    status: AgentStatus,
    active_turn_id: Option<String>,
    active_turn_cancel: Option<CancellationToken>,
    current_model: Option<String>,
    known_model_ids: Vec<String>,
    current_mode: Option<String>,
    current_thinking: Option<String>,
    synthetic_full_access_active: bool,
    config_options: Vec<AcpConfigOption>,
    slash_commands: Vec<AgentSlashCommand>,
    pending_permissions: HashMap<String, Value>,
    running_deferred_tools: HashSet<String>,
    assistant_buffer: String,
    user_buffer: String,
    reasoning_buffer: String,
    current_message_id: Option<String>,
    collecting_replay: bool,
    replay_items: Vec<Value>,
    closed: bool,
}

/// Live ACP session driving a single spawned ndjson stdio agent process.
pub struct AcpSession {
    spec: AcpProviderSpec,
    session_id: String,
    open_method: String,
    config: AgentSessionConfig,
    capabilities: AgentCapabilityFlags,
    transport: Arc<NdjsonRpcTransport>,
    terminals: Arc<AcpTerminalManager>,
    inner: Arc<Mutex<AcpSessionInner>>,
    events_tx: broadcast::Sender<AgentStreamEvent>,
    running_tools_notify: Arc<Notify>,
    pump_handle: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl AcpSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        spec: AcpProviderSpec,
        session_id: String,
        open_method: String,
        config: AgentSessionConfig,
        capabilities: AgentCapabilityFlags,
        transport: Arc<NdjsonRpcTransport>,
        initial_config_options: Vec<AcpConfigOption>,
        known_model_ids: Vec<String>,
        initial_model: Option<String>,
        initial_mode: Option<String>,
        buffered_replay: Vec<IncomingRpcMessage>,
        mut incoming_rx: mpsc::UnboundedReceiver<IncomingRpcMessage>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(1_024);
        let terminals = Arc::new(AcpTerminalManager::default());
        let synthetic_full_access_active = spec.synthetic_full_access_native_mode.is_some()
            && initial_mode.as_deref() == Some("full-access");
        let collecting_replay = !buffered_replay.is_empty();
        let inner = Arc::new(Mutex::new(AcpSessionInner {
            status: AgentStatus::Idle,
            active_turn_id: None,
            active_turn_cancel: None,
            current_model: initial_model,
            known_model_ids,
            current_mode: initial_mode,
            current_thinking: config.thinking.clone(),
            synthetic_full_access_active,
            config_options: initial_config_options,
            slash_commands: Vec::new(),
            pending_permissions: HashMap::new(),
            running_deferred_tools: HashSet::new(),
            assistant_buffer: String::new(),
            user_buffer: String::new(),
            reasoning_buffer: String::new(),
            current_message_id: None,
            collecting_replay,
            replay_items: Vec::new(),
            closed: false,
        }));

        let session = Arc::new(Self {
            spec,
            session_id,
            open_method,
            config,
            capabilities,
            transport,
            terminals,
            inner,
            events_tx,
            running_tools_notify: Arc::new(Notify::new()),
            pump_handle: Mutex::new(None),
        });

        for msg in buffered_replay {
            if let IncomingRpcMessage::Notification { method, params } = msg {
                session.handle_notification(&method, &params);
            }
        }
        {
            let mut guard = session.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.collecting_replay = false;
            guard.assistant_buffer.clear();
            guard.user_buffer.clear();
            guard.reasoning_buffer.clear();
            guard.current_message_id = None;
        }

        let weak_self = Arc::downgrade(&session);
        let handle = tokio::spawn(async move {
            while let Some(msg) = incoming_rx.recv().await {
                let Some(sess) = weak_self.upgrade() else {
                    break;
                };
                match msg {
                    IncomingRpcMessage::Notification { method, params } => {
                        sess.handle_notification(&method, &params);
                    }
                    IncomingRpcMessage::Request { id, method, params } => {
                        sess.handle_server_request(id, &method, params).await;
                    }
                    IncomingRpcMessage::LineOverflow { extracted_id } => {
                        sess.emit(AgentStreamEvent::TimelineItem {
                            item: json!({
                                "type": "error",
                                "code": "rpc_line_too_large",
                                "message": format!(
                                    "ACP stream line exceeded {} bytes (id={:?})",
                                    sess.spec.max_line_bytes, extracted_id
                                ),
                            }),
                            turn_id: sess.active_turn_id(),
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                    IncomingRpcMessage::Closed => {
                        let mut guard = sess.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.closed {
                            guard.status = AgentStatus::Closed;
                            guard.closed = true;
                            drop(guard);
                            sess.emit(AgentStreamEvent::StatusChanged {
                                status: AgentStatus::Closed,
                            });
                        }
                        break;
                    }
                }
            }
        });
        *session
            .pump_handle
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(handle);
        session
    }

    /// Returns which ACP RPC opened this session (`"session/new"`, `"session/load"`, or `"session/resume"`).
    pub fn open_method(&self) -> &str {
        &self.open_method
    }

    /// Returns the OS PID of the backing child process, if still available.
    pub fn pid(&self) -> Option<u32> {
        self.transport.pid()
    }

    /// Returns the `ManagedProcessLedger` record ID registered for this session process.
    pub fn ledger_record_id(&self) -> Option<String> {
        self.transport.ledger_record_id()
    }

    /// Returns the currently known dynamic ACP config options.
    pub fn config_options(&self) -> Vec<AcpConfigOption> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config_options
            .clone()
    }

    /// Returns the currently known slash commands (including vendor notifications like Kiro).
    pub fn slash_commands(&self) -> Vec<AgentSlashCommand> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .slash_commands
            .clone()
    }

    /// Returns the currently selected model ID.
    pub fn current_model(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_model
            .clone()
    }

    /// Returns the currently selected mode ID (preserving full URI mode IDs verbatim).
    pub fn current_mode(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .current_mode
            .clone()
    }

    fn emit(&self, event: AgentStreamEvent) {
        let _ = self.events_tx.send(event);
    }

    fn handle_notification(&self, method: &str, params: &Value) {
        if method == "session/update" {
            let update = params.get("update").unwrap_or(params);
            let kind = update
                .get("sessionUpdate")
                .or_else(|| update.get("type"))
                .and_then(Value::as_str)
                .unwrap_or("");
            match kind {
                "user_message_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.assistant_buffer.clear();
                        guard.current_message_id = None;
                        guard.user_buffer.push_str(&text);
                        (
                            guard.collecting_replay,
                            guard.active_turn_id.clone(),
                            guard.user_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "user_message",
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
                "agent_message_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, msg_id, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.user_buffer.clear();
                        guard.assistant_buffer.push_str(&text);
                        let mid = guard
                            .current_message_id
                            .get_or_insert_with(|| format!("amsg_{}", Uuid::new_v4().simple()))
                            .clone();
                        (
                            guard.collecting_replay,
                            mid,
                            guard.active_turn_id.clone(),
                            guard.assistant_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "assistant_message",
                        "messageId": msg_id,
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(last) = guard.replay_items.last_mut()
                            && last.get("messageId").and_then(Value::as_str) == Some(msg_id.as_str())
                        {
                            *last = item;
                        } else {
                            guard.replay_items.push(item);
                        }
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: Some(msg_id),
                        });
                    }
                }
                "agent_thought_chunk" => {
                    let text = extract_content_text(update.get("content").unwrap_or(update));
                    if text.is_empty() {
                        return;
                    }
                    let (replay, turn_id, accumulated) = {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        guard.reasoning_buffer.push_str(&text);
                        (
                            guard.collecting_replay,
                            guard.active_turn_id.clone(),
                            guard.reasoning_buffer.clone(),
                        )
                    };
                    let item = json!({
                        "type": "reasoning",
                        "text": accumulated,
                        "delta": text,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: None,
                        });
                    }
                }
                "tool_call" | "tool_call_update" => {
                    let call_id = update
                        .get("toolCallId")
                        .or_else(|| update.get("callId"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_owned();
                    if self.spec.ignore_relayed_subagent_tool_calls
                        && is_relayed_subagent_tool_call_id(&call_id)
                    {
                        return;
                    }
                    let title = update
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or(&call_id)
                        .to_owned();
                    let status = update
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("running")
                        .to_owned();
                    let tool_name = update.get("kind").and_then(Value::as_str).unwrap_or("tool");
                    let detail = map_acp_tool_detail(update);

                    if self.spec.defer_turn_on_running_tools {
                        let is_running = matches!(
                            status.as_str(),
                            "running" | "pending" | "in_progress"
                        );
                        let raw_input = update.get("rawInput").unwrap_or(&Value::Null);
                        let keeps_open = should_defer_turn_for_tool(tool_name, raw_input);
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        if is_running && keeps_open {
                            guard.running_deferred_tools.insert(call_id.clone());
                        } else {
                            guard.running_deferred_tools.remove(&call_id);
                            if guard.running_deferred_tools.is_empty() {
                                self.running_tools_notify.notify_waiters();
                            }
                        }
                    }

                    let replay = self
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .collecting_replay;
                    let turn_id = self.active_turn_id();
                    let item = json!({
                        "type": "tool_call",
                        "callId": call_id,
                        "name": tool_name,
                        "title": title,
                        "status": status,
                        "detail": detail,
                    });
                    if replay {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .replay_items
                            .push(item);
                    } else {
                        self.emit(AgentStreamEvent::TimelineItem {
                            item,
                            turn_id,
                            turn_trigger: false,
                            client_message_id: None,
                            identity: Some(call_id),
                        });
                    }
                }
                "plan" => {
                    let items: Vec<TaskTrackItem> = update
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .enumerate()
                                .map(|(idx, e)| TaskTrackItem {
                                    id: e
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned)
                                        .unwrap_or_else(|| format!("task_{idx}")),
                                    title: e
                                        .get("content")
                                        .or_else(|| e.get("title"))
                                        .and_then(Value::as_str)
                                        .unwrap_or_default()
                                        .to_owned(),
                                    status: e
                                        .get("status")
                                        .and_then(Value::as_str)
                                        .unwrap_or("pending")
                                        .to_owned(),
                                    detail: e
                                        .get("priority")
                                        .and_then(Value::as_str)
                                        .map(ToOwned::to_owned),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    self.emit(AgentStreamEvent::TasksUpdated { items });
                }
                "available_commands_update" => {
                    if let Some(arr) = update.get("availableCommands") {
                        let parsed = parse_slash_commands(arr);
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .slash_commands = parsed;
                    }
                }
                "current_mode_update" => {
                    if let Some(mode_id) = update
                        .get("currentModeId")
                        .or_else(|| update.get("modeId"))
                        .and_then(Value::as_str)
                    {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .current_mode = Some(mode_id.to_owned());
                    }
                }
                "config_option_update" => {
                    if let Some(arr) = update.get("configOptions") {
                        let parsed = parse_config_options(arr);
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for opt in &parsed {
                            if opt.is_model()
                                && let Some(ref val) = opt.current_value
                            {
                                guard.current_model = Some(val.clone());
                            } else if opt.is_mode()
                                && let Some(ref val) = opt.current_value
                            {
                                guard.current_mode = Some(val.clone());
                            } else if opt.is_thought_level() {
                                guard.current_thinking = opt.current_value.clone();
                            }
                        }
                        guard.config_options = parsed;
                    }
                }
                "usage_update" => {
                    let input_tokens = update
                        .get("inputTokens")
                        .or_else(|| update.get("used"))
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let output_tokens = update
                        .get("outputTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    self.emit(AgentStreamEvent::UsageUpdated {
                        input_tokens,
                        output_tokens,
                    });
                }
                _ => {}
            }
        } else if self.spec.extra_commands_notification.as_deref() == Some(method) {
            let raw_cmds = params.get("commands").unwrap_or(params);
            let parsed = parse_slash_commands(raw_cmds);
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .slash_commands = parsed;
        }
    }

    async fn handle_server_request(&self, id: Value, method: &str, params: Value) {
        match method {
            "session/request_permission" => {
                let raw_options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                // Strictly preserve wire order verbatim.
                let options = parse_permission_options(raw_options);
                let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
                let tool_name = tool_call
                    .get("title")
                    .or_else(|| tool_call.get("kind"))
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let permission_id = tool_call
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| format!("perm_{}", Uuid::new_v4().simple()));

                let synthetic_full = self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .synthetic_full_access_active;
                if synthetic_full
                    && let Some(allow_opt) = options
                        .iter()
                        .find(|o| o.kind == PermissionOptionKind::AllowAlways)
                        .or_else(|| options.iter().find(|o| o.kind.is_allow()))
                {
                    let _ = self
                        .transport
                        .respond_result(
                            id,
                            json!({
                                "outcome": {
                                    "outcome": "selected",
                                    "optionId": allow_opt.option_id,
                                }
                            }),
                        )
                        .await;
                    return;
                }

                match evaluate_acp_permission(&self.config.tool_policy, &tool_name, &options) {
                    AcpPermissionDecision::AutoAllow { option_id } => {
                        let _ = self
                            .transport
                            .respond_result(
                                id,
                                json!({
                                    "outcome": {
                                        "outcome": "selected",
                                        "optionId": option_id,
                                    }
                                }),
                            )
                            .await;
                    }
                    AcpPermissionDecision::AutoReject { option_id, .. } => {
                        let outcome = match option_id {
                            Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
                            None => json!({ "outcome": "cancelled" }),
                        };
                        let _ = self
                            .transport
                            .respond_result(id, json!({ "outcome": outcome }))
                            .await;
                    }
                    AcpPermissionDecision::PromptUser => {
                        self.inner
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .pending_permissions
                            .insert(permission_id.clone(), id);
                        let req = PermissionRequest {
                            permission_id,
                            agent_id: self.config.agent_id.clone(),
                            turn_id: self.active_turn_id(),
                            tool_name: tool_name.clone(),
                            title: tool_call
                                .get("title")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            description: tool_call
                                .get("description")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            input: tool_call
                                .get("rawInput")
                                .cloned()
                                .unwrap_or_else(|| tool_call.clone()),
                            options,
                            is_question: false,
                            questions: Vec::new(),
                        };
                        self.emit(AgentStreamEvent::PermissionRequested { request: req });
                    }
                }
            }
            "terminal/create" => match self.terminals.create(&params, &self.config.cwd).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/output" => match self.terminals.output(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/wait_for_exit" => match self.terminals.wait_for_exit(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/kill" => match self.terminals.kill(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            "terminal/release" => match self.terminals.release(&params).await {
                Ok(res) => {
                    let _ = self.transport.respond_result(id, res).await;
                }
                Err(msg) => {
                    let _ = self.transport.respond_error(id, -32001, &msg).await;
                }
            },
            other => {
                let _ = self
                    .transport
                    .respond_error(id, -32601, &format!("unsupported client method: {other}"))
                    .await;
            }
        }
    }

    async fn set_config_option_value(
        &self,
        config_id: &str,
        value: Value,
    ) -> Result<Value, AgentProviderError> {
        let cancel = CancellationToken::new();
        let resp = self
            .transport
            .request(
                "session/set_config_option",
                json!({
                    "sessionId": self.session_id,
                    "configId": config_id,
                    "value": value,
                }),
                Some(self.spec.request_timeout),
                cancel,
            )
            .await?;
        if let Some(arr) = resp.get("configOptions") {
            let parsed = parse_config_options(arr);
            if !parsed.is_empty() {
                self.inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .config_options = parsed;
            }
        }
        Ok(resp)
    }

    fn config_option_id(&self, predicate: impl Fn(&AcpConfigOption) -> bool) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config_options
            .iter()
            .find(|o| predicate(o))
            .map(|o| o.id.clone())
    }
}

impl AgentSession for AcpSession {
    fn session_id(&self) -> &str {
        &self.session_id
    }

    fn status(&self) -> AgentStatus {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).status
    }

    fn active_turn_id(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active_turn_id
            .clone()
    }

    fn try_handle_out_of_band(&self, _text: &str) -> BoxFuture<'_, Option<OutOfBandCommandResult>> {
        Box::pin(async { None })
    }

    fn send_prompt(
        &self,
        prompt: AgentPromptInput,
    ) -> BoxFuture<'_, Result<AgentRunResult, AgentProviderError>> {
        Box::pin(async move {
            let turn_id = format!("turn_{}", Uuid::new_v4().simple());
            let cancel = CancellationToken::new();
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.closed {
                    return Err(AgentProviderError::Other {
                        code: "session_closed",
                        message: "ACP session is closed".to_owned(),
                    });
                }
                guard.status = AgentStatus::Running;
                guard.active_turn_id = Some(turn_id.clone());
                guard.active_turn_cancel = Some(cancel.clone());
                guard.assistant_buffer.clear();
                guard.reasoning_buffer.clear();
                guard.running_deferred_tools.clear();
                guard.current_message_id = None;
            }

            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Running,
            });
            self.emit(AgentStreamEvent::TurnStarted {
                turn_id: turn_id.clone(),
            });
            self.emit(AgentStreamEvent::TimelineItem {
                item: json!({
                    "type": "user_message",
                    "text": prompt.text,
                    "messageId": format!("umsg_{turn_id}"),
                    "clientMessageId": prompt.client_message_id,
                    "author": prompt.author,
                }),
                turn_id: Some(turn_id.clone()),
                turn_trigger: true,
                client_message_id: prompt.client_message_id.clone(),
                identity: None,
            });

            let mut content_blocks = vec![json!({
                "type": "text",
                "text": prompt.text,
            })];
            for att in &prompt.attachments {
                content_blocks.push(att.clone());
            }

            let rpc_res = self
                .transport
                .request(
                    "session/prompt",
                    json!({
                        "sessionId": self.session_id,
                        "prompt": content_blocks,
                    }),
                    None,
                    cancel.clone(),
                )
                .await;

            // Antigravity `deferTurnOnRunningTools`: wait for background/running non-daemon
            // tools to finish after `session/prompt` returns `end_turn`, unless interrupted.
            if self.spec.defer_turn_on_running_tools
                && let Ok(ref resp) = rpc_res
                && resp.get("stopReason").and_then(Value::as_str) == Some("end_turn")
            {
                loop {
                    let has_running = !self
                        .inner
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .running_deferred_tools
                        .is_empty();
                    if !has_running || cancel.is_cancelled() {
                        break;
                    }
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => break,
                        _ = self.running_tools_notify.notified() => {}
                    }
                }
            }

            let last_assistant_text = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .assistant_buffer
                .clone();

            let (status, interrupted, error_msg) = match rpc_res {
                Ok(resp) => {
                    let stop_reason = resp
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("end_turn");
                    let was_cancelled = stop_reason == "cancelled";
                    if let Some(usage) = resp.get("usage") {
                        self.emit(AgentStreamEvent::UsageUpdated {
                            input_tokens: usage
                                .get("inputTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            output_tokens: usage
                                .get("outputTokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        });
                    }
                    if let Some(err) = parse_acp_turn_error(
                        &resp,
                        &last_assistant_text,
                        self.spec.ssh_auth_hint,
                    ) {
                        (AgentStatus::Error, false, Some(err))
                    } else {
                        (AgentStatus::Idle, was_cancelled, None)
                    }
                }
                Err(AgentProviderError::Cancelled) => (AgentStatus::Idle, true, None),
                Err(err) => {
                    let msg = if self.spec.ssh_auth_hint
                        && is_ssh_session()
                        && is_auth_error_text(&err.to_string())
                    {
                        format!(
                            "{} (SSH session detected: sign in locally or forward Antigravity auth)",
                            err
                        )
                    } else {
                        err.to_string()
                    };
                    (AgentStatus::Error, false, Some(msg))
                }
            };

            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if !guard.closed {
                    guard.status = status;
                }
                guard.active_turn_id = None;
                guard.active_turn_cancel = None;
                guard.running_deferred_tools.clear();
            }
            self.emit(AgentStreamEvent::TurnCompleted {
                turn_id: turn_id.clone(),
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg.clone(),
            });
            self.emit(AgentStreamEvent::StatusChanged { status });

            Ok(AgentRunResult {
                turn_id,
                status,
                interrupted,
                retracted_steer_texts: Vec::new(),
                error: error_msg,
            })
        })
    }

    fn steer_active_turn(
        &self,
        prompt: AgentPromptInput,
        _options: SteerOptions,
    ) -> BoxFuture<'_, SteerResult> {
        Box::pin(async move {
            if !self.spec.steer_pending_prompt {
                return SteerResult::Unavailable {
                    reason: "ACP protocol does not support mid-turn steer".to_owned(),
                };
            }
            let Some(turn_id) = self.active_turn_id() else {
                return SteerResult::Unavailable {
                    reason: "no active turn".to_owned(),
                };
            };
            let mut content_blocks = vec![json!({
                "type": "text",
                "text": prompt.text,
            })];
            for att in &prompt.attachments {
                content_blocks.push(att.clone());
            }
            match self
                .transport
                .notify(
                    "session/prompt",
                    json!({
                        "sessionId": self.session_id,
                        "prompt": content_blocks,
                    }),
                )
                .await
            {
                Ok(()) => SteerResult::Accepted {
                    turn_id,
                    denied_blocking_permission: false,
                },
                Err(err) => SteerResult::Failed {
                    reason: err.to_string(),
                },
            }
        })
    }

    fn interrupt(&self) -> BoxFuture<'_, Vec<String>> {
        Box::pin(async move {
            let _ = self
                .transport
                .notify(
                    "session/cancel",
                    json!({
                        "sessionId": self.session_id,
                    }),
                )
                .await;
            let cancel = {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                if guard.status == AgentStatus::Running {
                    guard.status = AgentStatus::Idle;
                }
                guard.active_turn_cancel.take()
            };
            if let Some(cancel) = cancel {
                cancel.cancel();
            }
            Vec::new()
        })
    }

    fn respond_permission(
        &self,
        response: PermissionResponse,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            let rpc_id = self
                .inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .pending_permissions
                .remove(&response.permission_id)
                .ok_or_else(|| {
                    AgentProviderError::PermissionNotFound(response.permission_id.clone())
                })?;

            let outcome = if response.cancelled {
                json!({ "outcome": "cancelled" })
            } else if let Some(ref oid) = response.option_id {
                json!({ "outcome": "selected", "optionId": oid })
            } else {
                json!({ "outcome": "cancelled" })
            };

            self.transport
                .respond_result(rpc_id, json!({ "outcome": outcome }))
                .await?;
            self.emit(AgentStreamEvent::PermissionResolved {
                permission_id: response.permission_id,
                option_id: response.option_id,
                cancelled: response.cancelled,
                auto_denied_for_steer: false,
                message: response.message,
            });
            Ok(())
        })
    }

    fn apply_options(
        &self,
        options: BTreeMap<String, Value>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            for (key, value) in options {
                if self.spec.auto_allow_mode_id.is_some()
                    && (key == "allow-all" || key == "allowAll")
                    && value.as_bool() == Some(true)
                {
                    if let Some(ref mode_id) = self.spec.auto_allow_mode_id {
                        self.set_mode(mode_id.clone()).await?;
                    }
                    continue;
                }
                if self.spec.supports_fast_option && key == "fast" {
                    self.set_config_option_value("fast", value).await?;
                    continue;
                }
                if key == "model"
                    && let Some(m) = value.as_str()
                {
                    self.set_model(m.to_owned()).await?;
                    continue;
                }
                if key == "mode"
                    && let Some(m) = value.as_str()
                {
                    self.set_mode(m.to_owned()).await?;
                    continue;
                }
                if (key == "thought_level" || key == "thinking")
                    && let Some(t) = value.as_str()
                {
                    self.set_thinking(Some(t.to_owned())).await?;
                    continue;
                }
                self.set_config_option_value(&key, value).await?;
            }
            Ok(())
        })
    }

    fn set_model(&self, model: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            // Antigravity compat: split `<model>-<effort>` when literal model ID isn't known.
            let (effective_model, split_effort) = if self.spec.split_legacy_model_effort {
                let known = &self
                    .inner
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .known_model_ids;
                split_antigravity_legacy_model_effort(&model, known)
            } else {
                (model.clone(), None)
            };

            let cancel = CancellationToken::new();
            let model_cfg_id = self.config_option_id(AcpConfigOption::is_model);
            if let Some(cfg_id) = model_cfg_id {
                self.set_config_option_value(&cfg_id, Value::String(effective_model.clone()))
                    .await?;
            } else {
                let res = self
                    .transport
                    .request(
                        "session/set_model",
                        json!({
                            "sessionId": self.session_id,
                            "modelId": effective_model,
                        }),
                        Some(self.spec.request_timeout),
                        cancel.clone(),
                    )
                    .await;
                if res.is_err() {
                    // Fallback to config option for agents that accept `model` dynamically.
                    self.set_config_option_value("model", Value::String(effective_model.clone()))
                        .await?;
                }
            }
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_model = Some(effective_model);
            if let Some(effort) = split_effort {
                let _ = self.set_thinking(Some(effort)).await;
            }
            Ok(())
        })
    }

    fn set_mode(&self, mode: String) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            // Preserve full URI mode IDs verbatim (e.g. Copilot URI mode IDs).
            let cancel = CancellationToken::new();
            let (wire_mode, synthetic_full) = match self.spec.synthetic_full_access_native_mode.as_deref() {
                Some(native) if mode == "full-access" => (native.to_owned(), true),
                _ => (mode.clone(), false),
            };
            if let Some(cfg_id) = self.config_option_id(AcpConfigOption::is_mode) {
                self.set_config_option_value(&cfg_id, Value::String(wire_mode))
                    .await?;
            } else {
                self.transport
                    .request(
                        "session/set_mode",
                        json!({
                            "sessionId": self.session_id,
                            "modeId": wire_mode,
                        }),
                        Some(self.spec.request_timeout),
                        cancel,
                    )
                    .await?;
            }
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.current_mode = Some(mode);
            guard.synthetic_full_access_active = synthetic_full;
            Ok(())
        })
    }

    fn set_thinking(
        &self,
        thinking: Option<String>,
    ) -> BoxFuture<'_, Result<(), AgentProviderError>> {
        Box::pin(async move {
            if let Some(ref level) = thinking {
                let thought_cfg_id = self
                    .config_option_id(AcpConfigOption::is_thought_level)
                    .unwrap_or_else(|| "thought_level".to_owned());
                self.set_config_option_value(&thought_cfg_id, Value::String(level.clone()))
                    .await?;
            }
            self.inner
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .current_thinking = thinking;
            Ok(())
        })
    }

    fn rewind(
        &self,
        _target_seq: u64,
        _scope: RewindScope,
    ) -> BoxFuture<'_, Result<RewindResult, AgentProviderError>> {
        Box::pin(async {
            Ok(RewindResult::NotApplied {
                reason: "ACP protocol does not support rewind".to_owned(),
            })
        })
    }

    fn describe_persistence(&self) -> Option<AgentPersistenceHandle> {
        if !self.capabilities.supports_session_persistence {
            return None;
        }
        Some(AgentPersistenceHandle {
            provider: self.spec.provider_id.clone(),
            session_id: self.session_id.clone(),
            is_session_id: true,
            metadata: BTreeMap::new(),
        })
    }

    fn can_stop_runtime(&self) -> bool {
        self.status() != AgentStatus::Running
    }

    fn events(&self) -> broadcast::Receiver<AgentStreamEvent> {
        self.events_tx.subscribe()
    }

    fn launch_wrap(&self) -> Option<&LaunchWrap> {
        self.config
            .launch_wrap
            .as_ref()
            .or(self.spec.launch_wrap.as_ref())
    }

    fn initial_replay_items(&self) -> Vec<Value> {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay_items
            .clone()
    }

    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            {
                let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                guard.closed = true;
                guard.status = AgentStatus::Closed;
                if let Some(c) = guard.active_turn_cancel.take() {
                    c.cancel();
                }
            }
            self.terminals.close_all().await;
            self.transport.close().await;
            if let Some(handle) = self
                .pump_handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                handle.abort();
            }
            self.emit(AgentStreamEvent::StatusChanged {
                status: AgentStatus::Closed,
            });
        })
    }
}

// ── Wire parsing helpers ─────────────────────────────────────────────────────

fn merge_agent_capabilities(base: &AgentCapabilityFlags, init_res: &Value) -> AgentCapabilityFlags {
    let mut caps = base.clone();
    let agent_caps = init_res.get("agentCapabilities").unwrap_or(&Value::Null);
    if !agent_caps.is_null() {
        let load = agent_caps
            .get("loadSession")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let resume = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("resume"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        let list = agent_caps
            .get("sessionCapabilities")
            .and_then(|s| s.get("list"))
            .is_some_and(|v| !v.is_null() && v.as_bool() != Some(false));
        caps.supports_session_persistence = load || resume;
        caps.supports_session_listing = list;
        if let Some(http_mcp) = agent_caps
            .get("mcpCapabilities")
            .and_then(|m| m.get("http"))
            .and_then(Value::as_bool)
        {
            caps.supports_mcp_servers = http_mcp;
        }
    }
    caps
}

fn build_acp_mcp_servers(config: &AgentSessionConfig) -> Vec<Value> {
    let Some(ref mcp) = config.mcp_endpoint else {
        return Vec::new();
    };
    vec![json!({
        "type": "http",
        "name": "lyrel",
        "url": mcp.url,
        "headers": [
            {
                "name": "Authorization",
                "value": format!("Bearer {}", mcp.token),
            }
        ]
    })]
}

fn parse_models_from_session(
    provider_id: &str,
    session_resp: &Value,
    config_options: &[AcpConfigOption],
) -> Vec<AgentModelDefinition> {
    let mut out = Vec::new();
    if let Some(models_obj) = session_resp.get("models") {
        let current = models_obj.get("currentModelId").and_then(Value::as_str);
        if let Some(arr) = models_obj.get("availableModels").and_then(Value::as_array) {
            for m in arr {
                let Some(id) = m
                    .get("modelId")
                    .or_else(|| m.get("id"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                let label = m
                    .get("name")
                    .or_else(|| m.get("label"))
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned();
                let description = m
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                out.push(AgentModelDefinition {
                    provider: provider_id.to_owned(),
                    id: id.to_owned(),
                    aliases: Vec::new(),
                    label,
                    description,
                    is_default: current.map(|cur| cur == id),
                    is_selectable: Some(true),
                    thinking_options: Vec::new(),
                    default_thinking_option_id: None,
                    metadata: BTreeMap::new(),
                });
            }
        }
    }
    if out.is_empty()
        && let Some(model_opt) = config_options.iter().find(|o| o.is_model())
    {
        for opt in &model_opt.options {
            out.push(AgentModelDefinition {
                provider: provider_id.to_owned(),
                id: opt.value.clone(),
                aliases: Vec::new(),
                label: opt.name.clone(),
                description: opt.description.clone(),
                is_default: model_opt
                    .current_value
                    .as_deref()
                    .map(|cur| cur == opt.value),
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata: BTreeMap::new(),
            });
        }
    }
    out
}

fn parse_models_from_cursor_response(provider_id: &str, resp: &Value) -> Vec<AgentModelDefinition> {
    let current = resp
        .get("currentModelId")
        .or_else(|| resp.get("defaultModelId"))
        .and_then(Value::as_str);
    let arr = resp
        .get("models")
        .or_else(|| resp.get("availableModels"))
        .and_then(Value::as_array)
        .or_else(|| resp.as_array());
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = m
                .get("modelId")
                .or_else(|| m.get("id"))
                .and_then(Value::as_str)?;
            let label = m
                .get("name")
                .or_else(|| m.get("displayName"))
                .or_else(|| m.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let mut metadata = BTreeMap::new();
            if let Some(fast) = m.get("supportsFast").or_else(|| m.get("fast")) {
                metadata.insert("fast".to_owned(), fast.clone());
            }
            Some(AgentModelDefinition {
                provider: provider_id.to_owned(),
                id: id.to_owned(),
                aliases: Vec::new(),
                label,
                description,
                is_default: m
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .or_else(|| current.map(|cur| cur == id)),
                is_selectable: Some(true),
                thinking_options: Vec::new(),
                default_thinking_option_id: None,
                metadata,
            })
        })
        .collect()
}

fn parse_modes_from_session(
    session_resp: &Value,
    config_options: &[AcpConfigOption],
) -> Vec<AgentModeDefinition> {
    if let Some(modes_obj) = session_resp.get("modes") {
        let parsed = parse_modes_from_value(modes_obj);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if let Some(mode_opt) = config_options.iter().find(|o| o.is_mode()) {
        return mode_opt
            .options
            .iter()
            .map(|opt| AgentModeDefinition {
                id: opt.value.clone(), // Preserve full URI mode IDs verbatim.
                label: opt.name.clone(),
                description: opt.description.clone(),
                ..Default::default()
            })
            .collect();
    }
    Vec::new()
}

fn parse_modes_from_value(val: &Value) -> Vec<AgentModeDefinition> {
    let arr = val
        .get("availableModes")
        .or_else(|| val.get("modes"))
        .and_then(Value::as_array);
    let Some(items) = arr else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|m| {
            let id = m
                .get("id")
                .or_else(|| m.get("modeId"))
                .and_then(Value::as_str)?;
            let label = m
                .get("name")
                .or_else(|| m.get("label"))
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned();
            let description = m
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            Some(AgentModeDefinition {
                id: id.to_owned(), // Preserve full URI mode IDs verbatim.
                label,
                description,
                ..Default::default()
            })
        })
        .collect()
}

fn extract_content_text(content: &Value) -> String {
    if let Some(s) = content.as_str() {
        return s.to_owned();
    }
    if let Some(s) = content.get("text").and_then(Value::as_str) {
        return s.to_owned();
    }
    String::new()
}

fn map_acp_tool_detail(update: &Value) -> ToolCallDetail {
    let kind = update.get("kind").and_then(Value::as_str).unwrap_or("");
    let raw_input = update.get("rawInput").unwrap_or(&Value::Null);
    match kind {
        "read" => ToolCallDetail::Read {
            path: raw_input
                .get("path")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            content: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        },
        "edit" => ToolCallDetail::Edit {
            path: raw_input
                .get("path")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            diff: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
        },
        "execute" => ToolCallDetail::Shell {
            command: raw_input
                .get("command")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            output: update
                .get("rawOutput")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            exit_code: update
                .get("rawOutput")
                .and_then(|o| o.get("exitCode"))
                .and_then(Value::as_i64)
                .map(|c| c as i32),
        },
        "search" => ToolCallDetail::Search {
            query: raw_input
                .get("query")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            matches: Vec::new(),
        },
        "fetch" => ToolCallDetail::Fetch {
            url: raw_input
                .get("url")
                .or_else(|| update.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            status: update
                .get("rawOutput")
                .and_then(|o| o.get("status"))
                .and_then(Value::as_u64)
                .map(|s| s as u16),
        },
        _ => ToolCallDetail::Generic {
            data: update.clone(),
        },
    }
}

async fn wait_for_initial_commands(
    commands_store: &Arc<Mutex<Vec<AgentSlashCommand>>>,
    commands_notify: &Arc<Notify>,
    timeout: Duration,
    cancel: &CancellationToken,
) {
    if !commands_store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
    {
        return;
    }
    let notified = commands_notify.notified();
    if !commands_store
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
    {
        return;
    }
    tokio::select! {
        biased;
        _ = cancel.cancelled() => {}
        _ = notified => {}
        _ = tokio::time::sleep(timeout) => {}
    }
}

impl AcpProvider {
    fn decorate_modes(&self, mut modes: Vec<AgentModeDefinition>) -> Vec<AgentModeDefinition> {
        if let Some(ref native_id) = self.spec.synthetic_full_access_native_mode {
            let has_full = modes.iter().any(|m| m.id == "full-access");
            if !has_full {
                let base_idx = modes.iter().position(|m| &m.id == native_id);
                let desc = Some(format!(
                    "Automatically approves tool calls (maps to native ACP mode '{native_id}')."
                ));
                let full_def = AgentModeDefinition {
                    id: "full-access".to_owned(),
                    label: "Full access".to_owned(),
                    description: desc,
                    is_unattended: Some(true),
                    permission_tier: Some("unrestricted".to_owned()),
                    ..Default::default()
                };
                if let Some(idx) = base_idx {
                    modes.insert(idx, full_def);
                } else {
                    modes.insert(0, full_def);
                }
            }
        }
        modes
    }
}

fn check_acp_agent_min_version(
    provider_id: &str,
    init_res: &Value,
    min_ver: (u64, u64, u64),
) -> Result<(), AgentProviderError> {
    let raw = init_res
        .get("agentInfo")
        .and_then(|i| i.get("version"))
        .and_then(Value::as_str);
    let Some(raw) = raw else {
        return Ok(());
    };
    let Some(parsed) = parse_simple_semver(raw) else {
        return Ok(());
    };
    if parsed < min_ver {
        return Err(AgentProviderError::Other {
            code: "provider_version_unsupported",
            message: format!(
                "{provider_id} version {raw} is unsupported; minimum required is {}.{}.{}",
                min_ver.0, min_ver.1, min_ver.2
            ),
        });
    }
    Ok(())
}

fn parse_simple_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw
        .trim()
        .strip_prefix('v')
        .unwrap_or(raw.trim())
        .split(['-', '+'])
        .next()?;
    let mut parts = cleaned.split('.');
    let maj = parts.next()?.parse::<u64>().ok()?;
    let min = parts.next()?.parse::<u64>().ok()?;
    let pat = parts.next().and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
    Some((maj, min, pat))
}

fn is_ssh_session() -> bool {
    std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("SSH_CLIENT").is_some()
        || std::env::var_os("SSH_TTY").is_some()
}

fn is_auth_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("auth")
        || lower.contains("sign in")
        || lower.contains("login")
        || lower.contains("unauthorized")
        || lower.contains("credential")
}

/// Returns `true` when `call_id` matches Antigravity relayed subagent format `<uuid>:<call>`.
pub fn is_relayed_subagent_tool_call_id(call_id: &str) -> bool {
    let Some((prefix, rest)) = call_id.split_once(':') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    Uuid::parse_str(prefix).is_ok()
}

fn parse_acp_turn_error(
    resp: &Value,
    last_assistant_message: &str,
    ssh_auth_hint: bool,
) -> Option<String> {
    let err_val = resp
        .get("error")
        .or_else(|| resp.get("_meta").and_then(|m| m.get("error")));
    if let Some(err) = err_val
        && !err.is_null()
    {
        let raw_msg = if let Some(s) = err.as_str() {
            s.to_owned()
        } else {
            err.get("message")
                .or_else(|| err.get("detail"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
                .unwrap_or_else(|| err.to_string())
        };
        if !raw_msg.trim().is_empty() {
            if ssh_auth_hint && is_ssh_session() && is_auth_error_text(&raw_msg) {
                return Some(format!(
                    "{raw_msg} (SSH session detected: sign in locally or forward Antigravity auth)"
                ));
            }
            return Some(raw_msg);
        }
    }
    let stop_reason = resp.get("stopReason").and_then(Value::as_str);
    if stop_reason == Some("error") {
        return Some("Agent turn stopped with error".to_owned());
    }
    if stop_reason == Some("end_turn")
        && !last_assistant_message.is_empty()
        && let Some(parsed) = parse_antigravity_turn_error(last_assistant_message)
    {
        if ssh_auth_hint && is_ssh_session() && is_auth_error_text(&parsed) {
            return Some(format!(
                "{parsed} (SSH session detected: sign in locally or forward Antigravity auth)"
            ));
        }
        return Some(parsed);
    }
    None
}

/// Ports Paseo `plugins/antigravity-provider/server/turn-error.ts` (`parseTurnError`):
/// extracts status code and executor errors placed inside assistant text on `end_turn`.
pub fn parse_antigravity_turn_error(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");

    // 1. Trailing warning: `\n⚠️?\s+<line>\n$`
    if let Some(stripped_end) = normalized.strip_suffix('\n')
        && let Some((_, last_line)) = stripped_end.rsplit_once('\n')
        && let Some(candidate) = strip_warning_prefix(last_line)
        && (is_status_error_line(candidate) || is_executor_error_line(candidate))
    {
        return Some(candidate.to_owned());
    }

    // 2. Standalone warning: `^\n?⚠️?\s*<line>\n?$`
    let trimmed_nl = normalized
        .strip_prefix('\n')
        .unwrap_or(&normalized)
        .strip_suffix('\n')
        .unwrap_or(normalized.strip_prefix('\n').unwrap_or(&normalized));
    if !trimmed_nl.contains('\n')
        && let Some(candidate) = strip_warning_prefix_loose(trimmed_nl)
        && is_status_error_line(candidate)
    {
        return Some(candidate.to_owned());
    }

    // 3. Legacy executor error (optional warning icon + arbitrary whitespace)
    let legacy = normalized
        .trim_start_matches(['⚠', '\u{fe0f}', ' ', '\t', '\n'])
        .trim_end_matches('\n');
    if is_executor_error_line(legacy) {
        return Some(legacy.to_owned());
    }

    None
}

fn strip_warning_prefix(line: &str) -> Option<&str> {
    let after_icon = line.strip_prefix('⚠')?.trim_start_matches('\u{fe0f}');
    let rest = after_icon.trim_start_matches([' ', '\t']);
    (rest.len() < after_icon.len() && !rest.is_empty()).then_some(rest)
}

fn strip_warning_prefix_loose(line: &str) -> Option<&str> {
    let after_icon = line.strip_prefix('⚠')?.trim_start_matches('\u{fe0f}');
    let rest = after_icon.trim_start_matches([' ', '\t']);
    (!rest.is_empty()).then_some(rest)
}

fn is_status_error_line(line: &str) -> bool {
    let Some((code_part, rest)) = line.split_once(" (code ") else {
        return false;
    };
    let mut chars = code_part.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_uppercase()
        || !chars.all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    {
        return false;
    }
    let Some((digits, msg)) = rest.split_once("): ") else {
        return false;
    };
    digits.len() == 3 && digits.chars().all(|c| c.is_ascii_digit()) && !msg.is_empty()
}

fn is_executor_error_line(line: &str) -> bool {
    (line.starts_with("agent executor error: ") || line.starts_with("failed to construct executor: "))
        && !line.contains('\n')
}

fn should_defer_turn_for_tool(tool_name: &str, input: &Value) -> bool {
    let Some(obj) = input.as_object() else {
        return true;
    };
    if obj.get("IsDaemon").and_then(Value::as_bool) == Some(true) {
        return false;
    }
    let recurring_schedule = tool_name == "schedule"
        && obj
            .get("CronExpression")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
    !recurring_schedule
}

fn split_antigravity_legacy_model_effort(
    model: &str,
    known_model_ids: &[String],
) -> (String, Option<String>) {
    if known_model_ids.iter().any(|id| id == model) {
        return (model.to_owned(), None);
    }
    for suffix in ["xhigh", "high", "medium", "low", "minimal"] {
        let needle = format!("-{suffix}");
        if let Some(base) = model.strip_suffix(&needle)
            && known_model_ids.iter().any(|id| id == base)
        {
            return (base.to_owned(), Some(suffix.to_owned()));
        }
    }
    (model.to_owned(), None)
}

async fn check_cached_binary_min_version(path: &std::path::Path, min_ver: (u64, u64, u64)) -> bool {
    type VersionCache = Mutex<HashMap<(String, u64, i64), bool>>;
    static CACHE: OnceLock<VersionCache> = OnceLock::new();
    let fp = stat_binary_fingerprint(path);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(ref f) = fp
        && let Some(&cached) = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&(f.path.clone(), f.size, f.mtime_ms))
    {
        return cached;
    }

    let mut cmd = Command::new(path);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let ok = match cmd.spawn() {
        Ok(child) => {
            let mut job = child
                .id()
                .and_then(crate::managed_processes::HelperJobObject::attach);
            let res = tokio::time::timeout(Duration::from_secs(2), child.wait_with_output()).await;
            if res.is_err()
                && let Some(j) = job.take()
            {
                j.terminate_and_close();
            }
            match res {
                Ok(Ok(out)) => {
                    let text = format!(
                        "{}\n{}",
                        String::from_utf8_lossy(&out.stdout),
                        String::from_utf8_lossy(&out.stderr)
                    );
                    text.split_whitespace()
                        .find_map(parse_simple_semver)
                        .is_none_or(|parsed| parsed >= min_ver)
                }
                _ => true,
            }
        }
        Err(_) => true,
    };

    if let Some(f) = fp {
        cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert((f.path, f.size, f.mtime_ms), ok);
    }
    ok
}
