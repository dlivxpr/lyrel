//! Single-writer terminal stream bridge (`0x01`–`0x08` binary slots, `64 KiB` chunked
//! replay reassembly, UTF-8 boundary-safe streaming decode, and typed `HostApi` DTOs).
//!
//! Pure codec/state logic compiles cleanly on `wasm32-unknown-unknown` with zero panics.

use std::collections::{BTreeMap, VecDeque};

use lyrel_protocol::binary::terminal::{
    TerminalReplayMetadata, TerminalResizeIntent, TerminalResizePayload, TerminalStreamFrame,
    TerminalStreamOpcode, decode_terminal_replay_metadata, encode_terminal_resize_payload,
    encode_terminal_stream_frame,
};
use nsh_core::prelude::*;
use serde_json::Value;

use crate::error::{CODE_INVALID_ARGUMENT, coded_error};

/// Maximum buffered bytes allowed for a single in-flight chunked replay (`32 MiB`).
pub const MAX_REPLAY_BYTES: usize = 32 * 1024 * 1024;

/// Maximum live `Output (0x01)` bytes buffered while a replay is active (`4 MiB`).
pub const MAX_REPLAY_LIVE_TAIL_BYTES: usize = 4 * 1024 * 1024;

/// Explicit ownership intent sent with binary `Resize (0x03)` frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PropEnum)]
pub enum TerminalResizeIntentKind {
    /// Claim active size ownership for this client (focus or explicit user interaction).
    Claim,
    /// Passive dimension update without stealing active size ownership.
    Update,
}

impl TerminalResizeIntentKind {
    /// Converts to the protocol wire enum.
    pub const fn to_protocol(self) -> TerminalResizeIntent {
        match self {
            Self::Claim => TerminalResizeIntent::Claim,
            Self::Update => TerminalResizeIntent::Update,
        }
    }
}

/// Public daemon descriptor for a managed **Terminal** (`DaemonTerminalInfo`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalInfoDto {
    /// Stable domain terminal identifier.
    pub terminal_id: String,
    /// Display title shown in Tabs / Side panes.
    pub title: String,
    /// Child OS PID when known.
    pub pid: Option<u32>,
    /// Current PTY rows.
    pub rows: u32,
    /// Current PTY columns.
    pub cols: u32,
    /// Working directory path.
    pub cwd: Option<String>,
    /// Owning workspace ID, if scoped to a workspace.
    pub workspace_id: Option<String>,
    /// Owning agent ID, if scoped to an agent session.
    pub agent_id: Option<String>,
    /// **Terminal profile** ID used at launch, if any.
    pub profile_id: Option<String>,
    /// ISO-8601 UTC creation timestamp.
    pub created_at: String,
    /// Whether the underlying PTY process is still alive.
    pub alive: bool,
    /// Process exit code once exited.
    pub exit_code: Option<i32>,
    /// Latest output revision reported by the worker.
    pub latest_revision: u64,
    /// Tracked activity state (`"idle"` or `"working"`).
    pub activity_state: String,
    /// Whether attention is currently required.
    pub requires_attention: bool,
    /// Attention reason (`"finished"` or `"needs_input"`), if any.
    pub attention_reason: Option<String>,
    /// Exit code reported by the most recent OSC 133 `D` command finish, if any.
    pub last_exit_code: Option<i32>,
    /// Optional stable program identifier from the primary OSC 7501 **Program status** record.
    pub program_app: Option<String>,
    /// Optional blocked reason (`"permission"`, `"question"`, or `"auth"`) from OSC 7501.
    pub blocked_kind: Option<String>,
    /// Optional progress percentage (`0..=100`) from the primary OSC 7501 record.
    pub progress: Option<u32>,
    /// Optional human-readable status message from the primary OSC 7501 record.
    pub status_message: Option<String>,
    /// Optional short status title from the primary OSC 7501 record.
    pub status_title: Option<String>,
    /// Owning WS source ID for size arbitration, if any.
    pub size_owner: Option<u64>,
}

/// Named **Terminal profile** template (`bash`, `zsh`, `fish`, `powershell`, or custom).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalProfileDto {
    /// Stable profile identifier.
    pub id: String,
    /// Human-readable label.
    pub label: String,
    /// Executable command path/name.
    pub command: String,
    /// Default startup arguments.
    pub args: Vec<String>,
    /// Optional default working directory.
    pub cwd: Option<String>,
    /// Shell family (`"bash"`, `"zsh"`, `"fish"`, `"powershell"`, or `"custom"`).
    pub shell: Option<String>,
    /// Whether this profile ships built-in.
    pub builtin: bool,
}

/// Input DTO for creating a managed **Terminal** (`create_terminal_request`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct CreateTerminalInputDto {
    /// Working directory for the PTY.
    pub cwd: String,
    /// Optional owning workspace ID.
    pub workspace_id: Option<String>,
    /// Optional display name/title.
    pub name: Option<String>,
    /// Optional owning agent session ID.
    pub agent_id: Option<String>,
    /// Optional startup command override.
    pub command: Option<String>,
    /// Optional startup arguments.
    pub args: Option<Vec<String>>,
    /// Optional **Terminal profile** ID (e.g. `"bash"`, `"zsh"`, `"fish"`, `"powershell"`).
    pub profile_id: Option<String>,
    /// Initial row count (defaults to `24`).
    pub rows: Option<u32>,
    /// Initial column count (defaults to `80`).
    pub cols: Option<u32>,
}

/// Subscription acknowledgment DTO returned by `HostApi.subscribeTerminal`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalSubscribeResultDto {
    /// Subscribed domain terminal ID.
    pub terminal_id: String,
    /// Assigned binary stream slot byte (`1..=255`).
    pub slot: u32,
    /// Latest output revision reported by the daemon.
    pub latest_revision: u64,
    /// Whether chunked `0x06`–`0x08` replay was negotiated.
    pub chunked_replay: bool,
    /// Current terminal metadata snapshot.
    pub terminal: TerminalInfoDto,
}

/// Tracked activity state returned by `focusTerminal` and `markTerminalRead`.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalActivityDto {
    /// Domain terminal ID.
    pub terminal_id: String,
    /// Activity state (`"idle"` or `"working"`).
    pub state: String,
    /// Whether attention is currently required.
    pub requires_attention: bool,
    /// Attention reason (`"finished"` or `"needs_input"`), if any.
    pub attention_reason: Option<String>,
    /// Last activity timestamp (ISO-8601), if recorded.
    pub last_activity_at: Option<String>,
    /// Last raw hook event name, if recorded.
    pub last_event: Option<String>,
    /// Exit code reported by the most recent OSC 133 `D` command finish, if any.
    pub last_exit_code: Option<i32>,
    /// Optional stable program identifier from the primary OSC 7501 **Program status** record.
    pub program_app: Option<String>,
    /// Optional blocked reason (`"permission"`, `"question"`, or `"auth"`) from OSC 7501.
    pub blocked_kind: Option<String>,
    /// Optional progress percentage (`0..=100`) from the primary OSC 7501 record.
    pub progress: Option<u32>,
    /// Optional human-readable status message from the primary OSC 7501 record.
    pub status_message: Option<String>,
    /// Optional short status title from the primary OSC 7501 record.
    pub status_title: Option<String>,
}

/// Clean output and status snapshot for the most recent OSC 133 **Command zone**
/// (`lyrel.terminal.command_output.response`).
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalCommandOutputDto {
    /// Clean output text of the most recent command zone (excluding prompt and input), or `null` if unavailable.
    pub output: Option<String>,
    /// Exit code reported by OSC 133 `D` when the command finished, if available.
    pub exit_code: Option<i32>,
    /// Whether the most recent command is currently still running.
    pub running: bool,
    /// Whether the command output was truncated because the prompt was evicted from scrollback.
    pub truncated: bool,
}

/// Stream event delivered from Rust's single-writer terminal bridge to TSX listeners.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct TerminalStreamEventDto {
    /// Event kind: `"output"`, `"replayBegin"`, `"replayComplete"`, `"restore"`, `"exit"`, `"attention"`, `"changed"`, or `"error"`.
    pub kind: String,
    /// Owning host ID.
    pub host_id: String,
    /// Target domain terminal ID.
    pub terminal_id: String,
    /// Multiplexed binary slot byte when known.
    pub slot: Option<u32>,
    /// UTF-8 decoded PTY output or reassembled replay bytes.
    pub data: Option<String>,
    /// Terminal rows metadata (for `replayBegin` / `replayComplete`).
    pub rows: Option<u32>,
    /// Terminal columns metadata (for `replayBegin` / `replayComplete`).
    pub cols: Option<u32>,
    /// Retained scrollback lines reported by `ReplayBegin (0x06)`.
    pub retained_history_lines: Option<u64>,
    /// Exit code (for `exit`).
    pub exit_code: Option<i32>,
    /// Exit signal name (for `exit`).
    pub signal: Option<String>,
    /// Attention reason (`"finished"` / `"needs_input"`) or change detail.
    pub reason: Option<String>,
    /// Recoverable error message (for `error`).
    pub error: Option<String>,
}

/// UTF-8 carry decoder preventing multi-byte CJK sequences split across binary frames
/// from becoming U+FFFD replacement characters.
#[derive(Debug, Default)]
struct Utf8CarryDecoder {
    pending: Vec<u8>,
}

impl Utf8CarryDecoder {
    fn push(&mut self, chunk: &[u8]) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        let mut combined;
        let slice: &[u8] = if self.pending.is_empty() {
            chunk
        } else {
            combined = Vec::with_capacity(self.pending.len() + chunk.len());
            combined.extend_from_slice(&self.pending);
            combined.extend_from_slice(chunk);
            self.pending.clear();
            &combined
        };

        let mut out = String::with_capacity(slice.len());
        let mut rest = slice;
        while !rest.is_empty() {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // Safety: guaranteed valid UTF-8 by `Utf8Error::valid_up_to()`.
                        out.push_str(&String::from_utf8_lossy(&rest[..valid_up_to]));
                    }
                    if let Some(error_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        rest = &rest[valid_up_to + error_len..];
                    } else {
                        // Incomplete multi-byte sequence at frame boundary: retain for next chunk.
                        self.pending.extend_from_slice(&rest[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        out
    }

    fn flush_lossy(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let out = String::from_utf8_lossy(&self.pending).into_owned();
        self.pending.clear();
        out
    }

    fn reset(&mut self) {
        self.pending.clear();
    }
}

struct ActiveReplayState {
    metadata: TerminalReplayMetadata,
    buffer: Vec<u8>,
    live_tail: VecDeque<Vec<u8>>,
    live_tail_bytes: usize,
}

struct SlotState {
    terminal_id: String,
    utf8: Utf8CarryDecoder,
    replay: Option<ActiveReplayState>,
}

/// Per-connection binary slot multiplexer and chunked replay reassembler (`0x01`–`0x08`).
#[derive(Default)]
pub struct TerminalSlotBridge {
    host_id: String,
    slot_to_state: BTreeMap<u8, SlotState>,
    terminal_to_slot: BTreeMap<String, u8>,
}

impl TerminalSlotBridge {
    /// Creates a new bridge bound to `host_id`.
    pub fn new(host_id: String) -> Self {
        Self {
            host_id,
            slot_to_state: BTreeMap::new(),
            terminal_to_slot: BTreeMap::new(),
        }
    }

    /// Registers or replaces the slot ↔ `terminal_id` mapping on `subscribe_terminal_response`.
    ///
    /// Re-registering the exact same `(slot, terminal_id)` pair is a no-op so in-flight chunked
    /// replay buffers and partial UTF-8 carry bytes are never wiped.
    pub fn register_slot(&mut self, slot: u8, terminal_id: String) {
        if self
            .slot_to_state
            .get(&slot)
            .map(|s| s.terminal_id.as_str())
            == Some(terminal_id.as_str())
            && self.terminal_to_slot.get(&terminal_id).copied() == Some(slot)
        {
            return;
        }
        if let Some(old_slot) = self.terminal_to_slot.insert(terminal_id.clone(), slot)
            && old_slot != slot
        {
            self.slot_to_state.remove(&old_slot);
        }
        if let Some(prev) = self.slot_to_state.remove(&slot)
            && prev.terminal_id != terminal_id
        {
            self.terminal_to_slot.remove(&prev.terminal_id);
        }
        self.slot_to_state.insert(
            slot,
            SlotState {
                terminal_id,
                utf8: Utf8CarryDecoder::default(),
                replay: None,
            },
        );
    }

    /// Releases a slot binding by `terminal_id`.
    pub fn unregister_terminal(&mut self, terminal_id: &str) -> Option<u8> {
        let slot = self.terminal_to_slot.remove(terminal_id)?;
        self.slot_to_state.remove(&slot);
        Some(slot)
    }

    /// Looks up the active binary slot for `terminal_id`.
    pub fn slot_for_terminal(&self, terminal_id: &str) -> Option<u8> {
        self.terminal_to_slot.get(terminal_id).copied()
    }

    /// Clears all slot bindings (e.g. on socket disconnect).
    pub fn clear(&mut self) {
        self.slot_to_state.clear();
        self.terminal_to_slot.clear();
    }

    /// Consumes an inbound binary terminal stream frame (`0x01`–`0x08`) and emits
    /// zero or more ordered [`TerminalStreamEventDto`] events for TSX delivery.
    pub fn ingest_binary_frame(
        &mut self,
        frame: TerminalStreamFrame,
    ) -> Vec<TerminalStreamEventDto> {
        let slot = frame.slot;
        let Some(state) = self.slot_to_state.get_mut(&slot) else {
            return Vec::new();
        };
        let host_id = self.host_id.clone();
        let terminal_id = state.terminal_id.clone();

        match frame.opcode {
            TerminalStreamOpcode::Output => {
                if let Some(replay) = state.replay.as_mut() {
                    let len = frame.payload.len();
                    if replay.live_tail_bytes.saturating_add(len) > MAX_REPLAY_LIVE_TAIL_BYTES {
                        // Overflow guard: abort replay state and emit recoverable error.
                        state.replay = None;
                        state.utf8.reset();
                        return vec![TerminalStreamEventDto {
                            kind: "error".to_owned(),
                            host_id,
                            terminal_id,
                            slot: Some(u32::from(slot)),
                            data: None,
                            rows: None,
                            cols: None,
                            retained_history_lines: None,
                            exit_code: None,
                            signal: None,
                            reason: Some("replay_live_tail_overflow".to_owned()),
                            error: Some(coded_error(
                                "ERR_TERMINAL_REPLAY_OVERFLOW",
                                "live output exceeded 4 MiB replay tail buffer",
                                true,
                            )),
                        }];
                    }
                    replay.live_tail_bytes += len;
                    replay.live_tail.push_back(frame.payload.to_vec());
                    return Vec::new();
                }
                let decoded = state.utf8.push(&frame.payload);
                if decoded.is_empty() {
                    return Vec::new();
                }
                vec![TerminalStreamEventDto {
                    kind: "output".to_owned(),
                    host_id,
                    terminal_id,
                    slot: Some(u32::from(slot)),
                    data: Some(decoded),
                    rows: None,
                    cols: None,
                    retained_history_lines: None,
                    exit_code: None,
                    signal: None,
                    reason: None,
                    error: None,
                }]
            }
            TerminalStreamOpcode::Restore => {
                state.replay = None;
                state.utf8.reset();
                let decoded = String::from_utf8_lossy(&frame.payload).into_owned();
                vec![TerminalStreamEventDto {
                    kind: "restore".to_owned(),
                    host_id,
                    terminal_id,
                    slot: Some(u32::from(slot)),
                    data: Some(decoded),
                    rows: None,
                    cols: None,
                    retained_history_lines: None,
                    exit_code: None,
                    signal: None,
                    reason: None,
                    error: None,
                }]
            }
            TerminalStreamOpcode::ReplayBegin => {
                let meta = match decode_terminal_replay_metadata(&frame.payload) {
                    Ok(m) => m,
                    Err(err) => {
                        state.replay = None;
                        return vec![TerminalStreamEventDto {
                            kind: "error".to_owned(),
                            host_id,
                            terminal_id,
                            slot: Some(u32::from(slot)),
                            data: None,
                            rows: None,
                            cols: None,
                            retained_history_lines: None,
                            exit_code: None,
                            signal: None,
                            reason: Some("invalid_replay_begin".to_owned()),
                            error: Some(coded_error(
                                CODE_INVALID_ARGUMENT,
                                format!("invalid ReplayBegin payload: {err}"),
                                false,
                            )),
                        }];
                    }
                };
                let rows = meta.rows;
                let cols = meta.cols;
                let retained = meta.retained_history_lines;
                state.utf8.reset();
                state.replay = Some(ActiveReplayState {
                    metadata: meta,
                    buffer: Vec::new(),
                    live_tail: VecDeque::new(),
                    live_tail_bytes: 0,
                });
                vec![TerminalStreamEventDto {
                    kind: "replayBegin".to_owned(),
                    host_id,
                    terminal_id,
                    slot: Some(u32::from(slot)),
                    data: None,
                    rows: Some(rows),
                    cols: Some(cols),
                    retained_history_lines: Some(retained),
                    exit_code: None,
                    signal: None,
                    reason: None,
                    error: None,
                }]
            }
            TerminalStreamOpcode::ReplayData => {
                let Some(replay) = state.replay.as_mut() else {
                    return Vec::new();
                };
                if replay.buffer.len().saturating_add(frame.payload.len()) > MAX_REPLAY_BYTES {
                    state.replay = None;
                    return vec![TerminalStreamEventDto {
                        kind: "error".to_owned(),
                        host_id,
                        terminal_id,
                        slot: Some(u32::from(slot)),
                        data: None,
                        rows: None,
                        cols: None,
                        retained_history_lines: None,
                        exit_code: None,
                        signal: None,
                        reason: Some("replay_overflow".to_owned()),
                        error: Some(coded_error(
                            "ERR_TERMINAL_REPLAY_OVERFLOW",
                            "chunked replay exceeded 32 MiB client buffer cap",
                            true,
                        )),
                    }];
                }
                replay.buffer.extend_from_slice(&frame.payload);
                Vec::new()
            }
            TerminalStreamOpcode::ReplayEnd => {
                let Some(mut replay) = state.replay.take() else {
                    return Vec::new();
                };
                let replayed = String::from_utf8_lossy(&replay.buffer).into_owned();
                let mut events = vec![TerminalStreamEventDto {
                    kind: "replayComplete".to_owned(),
                    host_id: host_id.clone(),
                    terminal_id: terminal_id.clone(),
                    slot: Some(u32::from(slot)),
                    data: Some(replayed),
                    rows: Some(replay.metadata.rows),
                    cols: Some(replay.metadata.cols),
                    retained_history_lines: Some(replay.metadata.retained_history_lines),
                    exit_code: None,
                    signal: None,
                    reason: None,
                    error: None,
                }];
                // Flush any live `Output (0x01)` chunks buffered during replay in strict order.
                while let Some(live_chunk) = replay.live_tail.pop_front() {
                    let decoded = state.utf8.push(&live_chunk);
                    if !decoded.is_empty() {
                        events.push(TerminalStreamEventDto {
                            kind: "output".to_owned(),
                            host_id: host_id.clone(),
                            terminal_id: terminal_id.clone(),
                            slot: Some(u32::from(slot)),
                            data: Some(decoded),
                            rows: None,
                            cols: None,
                            retained_history_lines: None,
                            exit_code: None,
                            signal: None,
                            reason: None,
                            error: None,
                        });
                    }
                }
                events
            }
            // Client-bound Input/Resize/Legacy Snapshot are ignored on inbound.
            TerminalStreamOpcode::Input
            | TerminalStreamOpcode::Resize
            | TerminalStreamOpcode::Snapshot => Vec::new(),
        }
    }

    /// Flushes any trailing incomplete UTF-8 bytes when a terminal exits cleanly.
    pub fn flush_terminal_exit(&mut self, terminal_id: &str) -> Option<String> {
        let slot = self.terminal_to_slot.get(terminal_id).copied()?;
        let state = self.slot_to_state.get_mut(&slot)?;
        let tail = state.utf8.flush_lossy();
        if tail.is_empty() { None } else { Some(tail) }
    }
}

/// Encodes a client-to-daemon binary `Input (0x02)` frame.
pub fn encode_input_frame(slot: u8, bytes: &[u8]) -> bytes::Bytes {
    encode_terminal_stream_frame(&TerminalStreamFrame {
        opcode: TerminalStreamOpcode::Input,
        slot,
        payload: bytes::Bytes::copy_from_slice(bytes),
    })
}

/// Encodes a client-to-daemon binary `Resize (0x03)` frame with explicit `intent`.
pub fn encode_resize_frame(
    slot: u8,
    rows: u32,
    cols: u32,
    intent: TerminalResizeIntent,
) -> Result<bytes::Bytes, String> {
    let payload = encode_terminal_resize_payload(&TerminalResizePayload {
        rows,
        cols,
        intent: Some(intent),
    })
    .map_err(|err| coded_error(CODE_INVALID_ARGUMENT, err.to_string(), false))?;
    Ok(encode_terminal_stream_frame(&TerminalStreamFrame {
        opcode: TerminalStreamOpcode::Resize,
        slot,
        payload,
    }))
}

// ── Pure JSON Decoders ───────────────────────────────────────────────────────

fn payload_of(resp: &Value) -> &Value {
    resp.get("payload").unwrap_or(resp)
}

fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

fn req_str(v: &Value, key: &str) -> String {
    opt_str(v, key).unwrap_or_default()
}

fn opt_progress(v: &Value, key: &str) -> Option<u32> {
    v.get(key)
        .and_then(Value::as_u64)
        .filter(|&n| n <= 100)
        .map(|n| n as u32)
}

pub fn parse_terminal_info(v: &Value) -> TerminalInfoDto {
    TerminalInfoDto {
        terminal_id: req_str(v, "terminalId"),
        title: opt_str(v, "title").unwrap_or_else(|| req_str(v, "terminalId")),
        pid: v.get("pid").and_then(Value::as_u64).map(|n| n as u32),
        rows: v.get("rows").and_then(Value::as_u64).unwrap_or(24) as u32,
        cols: v.get("cols").and_then(Value::as_u64).unwrap_or(80) as u32,
        cwd: opt_str(v, "cwd"),
        workspace_id: opt_str(v, "workspaceId"),
        agent_id: opt_str(v, "agentId"),
        profile_id: opt_str(v, "profileId"),
        created_at: req_str(v, "createdAt"),
        alive: v.get("alive").and_then(Value::as_bool).unwrap_or(true),
        exit_code: v.get("exitCode").and_then(Value::as_i64).map(|n| n as i32),
        latest_revision: v.get("latestRevision").and_then(Value::as_u64).unwrap_or(0),
        activity_state: opt_str(v, "activityState").unwrap_or_else(|| "idle".to_owned()),
        requires_attention: v
            .get("requiresAttention")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        attention_reason: opt_str(v, "attentionReason"),
        last_exit_code: v
            .get("lastExitCode")
            .and_then(Value::as_i64)
            .map(|n| n as i32),
        program_app: opt_str(v, "programApp"),
        blocked_kind: opt_str(v, "blockedKind"),
        progress: opt_progress(v, "progress"),
        status_message: opt_str(v, "statusMessage"),
        status_title: opt_str(v, "statusTitle"),
        size_owner: v.get("sizeOwner").and_then(Value::as_u64),
    }
}

pub fn parse_terminal_list(resp: &Value) -> Vec<TerminalInfoDto> {
    let p = payload_of(resp);
    p.get("terminals")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().map(parse_terminal_info).collect())
        .unwrap_or_default()
}

pub fn parse_terminal_single(resp: &Value) -> TerminalInfoDto {
    let p = payload_of(resp);
    let inner = p.get("terminal").unwrap_or(p);
    parse_terminal_info(inner)
}

pub fn parse_terminal_subscribe_result(resp: &Value) -> TerminalSubscribeResultDto {
    let p = payload_of(resp);
    let terminal = p
        .get("terminal")
        .map(parse_terminal_info)
        .unwrap_or_else(|| parse_terminal_info(p));
    TerminalSubscribeResultDto {
        terminal_id: opt_str(p, "terminalId").unwrap_or_else(|| terminal.terminal_id.clone()),
        slot: p.get("slot").and_then(Value::as_u64).unwrap_or(0) as u32,
        latest_revision: p
            .get("latestRevision")
            .and_then(Value::as_u64)
            .unwrap_or(terminal.latest_revision),
        chunked_replay: p
            .get("chunkedReplay")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        terminal,
    }
}

pub fn parse_terminal_profiles(resp: &Value) -> Vec<TerminalProfileDto> {
    let p = payload_of(resp);
    p.get("profiles")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|item| TerminalProfileDto {
                    id: req_str(item, "id"),
                    label: opt_str(item, "label").unwrap_or_else(|| req_str(item, "id")),
                    command: req_str(item, "command"),
                    args: item
                        .get("args")
                        .and_then(Value::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(Value::as_str)
                                .map(ToOwned::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    cwd: opt_str(item, "cwd"),
                    shell: opt_str(item, "shell"),
                    builtin: item
                        .get("builtin")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_terminal_activity(resp: &Value) -> TerminalActivityDto {
    let p = payload_of(resp);
    let act = p.get("activity").unwrap_or(p);
    TerminalActivityDto {
        terminal_id: opt_str(act, "terminalId").unwrap_or_else(|| req_str(p, "terminalId")),
        state: opt_str(act, "state").unwrap_or_else(|| "idle".to_owned()),
        requires_attention: act
            .get("requiresAttention")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        attention_reason: opt_str(act, "attentionReason"),
        last_activity_at: opt_str(act, "lastActivityAt"),
        last_event: opt_str(act, "lastEvent"),
        last_exit_code: act
            .get("lastExitCode")
            .and_then(Value::as_i64)
            .map(|n| n as i32),
        program_app: opt_str(act, "programApp"),
        blocked_kind: opt_str(act, "blockedKind"),
        progress: opt_progress(act, "progress"),
        status_message: opt_str(act, "statusMessage"),
        status_title: opt_str(act, "statusTitle"),
    }
}

pub fn parse_capture_output(resp: &Value) -> String {
    let p = payload_of(resp);
    opt_str(p, "output").unwrap_or_default()
}

pub fn parse_terminal_command_output(resp: &Value) -> TerminalCommandOutputDto {
    let p = payload_of(resp);
    TerminalCommandOutputDto {
        output: opt_str(p, "output"),
        exit_code: p.get("exitCode").and_then(Value::as_i64).map(|n| n as i32),
        running: p.get("running").and_then(Value::as_bool).unwrap_or(false),
        truncated: p.get("truncated").and_then(Value::as_bool).unwrap_or(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use lyrel_protocol::binary::terminal::{
        decode_terminal_resize_payload, decode_terminal_stream_frame,
        encode_terminal_replay_metadata,
    };

    #[test]
    fn reassembles_chunked_replay_and_flushes_live_tail_in_order() {
        let mut bridge = TerminalSlotBridge::new("host_1".to_owned());
        bridge.register_slot(3, "term_abc".to_owned());

        let meta = encode_terminal_replay_metadata(&TerminalReplayMetadata {
            rows: 30,
            cols: 120,
            retained_history_lines: 450,
        })
        .unwrap();

        // Split a multi-byte CJK character ("中" = E4 B8 AD) across ReplayData chunks.
        let cjk = "hello 世界\r\n".as_bytes();
        let split_idx = 7;

        let ev_begin = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayBegin,
            slot: 3,
            payload: meta,
        });
        assert_eq!(ev_begin.len(), 1);
        assert_eq!(ev_begin[0].kind, "replayBegin");
        assert_eq!(ev_begin[0].rows, Some(30));
        assert_eq!(ev_begin[0].cols, Some(120));
        assert_eq!(ev_begin[0].retained_history_lines, Some(450));

        assert!(
            bridge
                .ingest_binary_frame(TerminalStreamFrame {
                    opcode: TerminalStreamOpcode::ReplayData,
                    slot: 3,
                    payload: Bytes::copy_from_slice(&cjk[..split_idx]),
                })
                .is_empty()
        );

        // Live output arriving mid-replay must be queued until ReplayEnd.
        assert!(
            bridge
                .ingest_binary_frame(TerminalStreamFrame {
                    opcode: TerminalStreamOpcode::Output,
                    slot: 3,
                    payload: Bytes::from_static(b"LIVE_TAIL"),
                })
                .is_empty()
        );

        assert!(
            bridge
                .ingest_binary_frame(TerminalStreamFrame {
                    opcode: TerminalStreamOpcode::ReplayData,
                    slot: 3,
                    payload: Bytes::copy_from_slice(&cjk[split_idx..]),
                })
                .is_empty()
        );

        let ev_end = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayEnd,
            slot: 3,
            payload: Bytes::new(),
        });
        assert_eq!(ev_end.len(), 2);
        assert_eq!(ev_end[0].kind, "replayComplete");
        assert_eq!(ev_end[0].data.as_deref(), Some("hello 世界\r\n"));
        assert_eq!(ev_end[1].kind, "output");
        assert_eq!(ev_end[1].data.as_deref(), Some("LIVE_TAIL"));
    }

    #[test]
    fn preserves_cjk_utf8_across_live_output_frames() {
        let mut bridge = TerminalSlotBridge::new("host_1".to_owned());
        bridge.register_slot(1, "term_utf8".to_owned());

        let bytes = "终端中文".as_bytes();
        // Split right inside the second byte of "终" (E7 BB 88).
        let e1 = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Output,
            slot: 1,
            payload: Bytes::copy_from_slice(&bytes[..2]),
        });
        assert!(e1.is_empty());

        let e2 = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Output,
            slot: 1,
            payload: Bytes::copy_from_slice(&bytes[2..]),
        });
        assert_eq!(e2.len(), 1);
        assert_eq!(e2[0].data.as_deref(), Some("终端中文"));
    }

    #[test]
    fn handles_legacy_restore_frame() {
        let mut bridge = TerminalSlotBridge::new("host_1".to_owned());
        bridge.register_slot(2, "term_legacy".to_owned());

        let evs = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::Restore,
            slot: 2,
            payload: Bytes::from_static(b"\x1b[2Jlegacy"),
        });
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].kind, "restore");
        assert_eq!(evs[0].data.as_deref(), Some("\x1b[2Jlegacy"));
    }

    #[test]
    fn encodes_resize_claim_and_update_binary_frames() {
        let claim_bytes = encode_resize_frame(5, 40, 120, TerminalResizeIntent::Claim).unwrap();
        let frame = decode_terminal_stream_frame(claim_bytes).unwrap();
        assert_eq!(frame.opcode, TerminalStreamOpcode::Resize);
        assert_eq!(frame.slot, 5);
        let parsed = decode_terminal_resize_payload(&frame.payload).unwrap();
        assert_eq!(parsed.rows, 40);
        assert_eq!(parsed.cols, 120);
        assert_eq!(parsed.intent, Some(TerminalResizeIntent::Claim));

        let upd_bytes = encode_resize_frame(5, 24, 80, TerminalResizeIntent::Update).unwrap();
        let frame2 = decode_terminal_stream_frame(upd_bytes).unwrap();
        let parsed2 = decode_terminal_resize_payload(&frame2.payload).unwrap();
        assert_eq!(parsed2.intent, Some(TerminalResizeIntent::Update));
    }

    #[test]
    fn rejects_zero_dimensions_in_resize_frame() {
        assert!(encode_resize_frame(1, 0, 80, TerminalResizeIntent::Claim).is_err());
        assert!(encode_resize_frame(1, 24, 0, TerminalResizeIntent::Update).is_err());
    }

    #[test]
    fn parses_terminal_list_profiles_and_activity_dtos() {
        let list_json = serde_json::json!({
            "payload": {
                "terminals": [{
                    "terminalId": "trm_1",
                    "title": "PowerShell",
                    "pid": 1234,
                    "rows": 24,
                    "cols": 80,
                    "cwd": "C:\\repo",
                    "workspaceId": "ws_1",
                    "profileId": "powershell",
                    "createdAt": "2026-12-27T00:00:00Z",
                    "alive": true,
                    "latestRevision": 7,
                    "activityState": "working",
                    "requiresAttention": true,
                    "attentionReason": "needs_input",
                    "sizeOwner": 42
                }]
            }
        });
        let list = parse_terminal_list(&list_json);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].terminal_id, "trm_1");
        assert_eq!(list[0].profile_id.as_deref(), Some("powershell"));
        assert_eq!(list[0].size_owner, Some(42));
        assert!(list[0].requires_attention);

        let profiles_json = serde_json::json!({
            "payload": {
                "profiles": [{
                    "id": "bash",
                    "label": "Bash",
                    "command": "bash",
                    "args": ["-l"],
                    "shell": "bash",
                    "builtin": true
                }]
            }
        });
        let profiles = parse_terminal_profiles(&profiles_json);
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].shell.as_deref(), Some("bash"));
        assert!(profiles[0].builtin);

        let act_json = serde_json::json!({
            "payload": {
                "terminalId": "trm_1",
                "activity": {
                    "terminalId": "trm_1",
                    "state": "idle",
                    "requiresAttention": false
                }
            }
        });
        let act = parse_terminal_activity(&act_json);
        assert_eq!(act.terminal_id, "trm_1");
        assert_eq!(act.state, "idle");
        assert!(!act.requires_attention);
    }

    #[test]
    fn re_registering_same_slot_and_terminal_preserves_in_flight_replay() {
        let mut bridge = TerminalSlotBridge::new("host_1".to_owned());
        bridge.register_slot(4, "term_same".to_owned());

        let meta = encode_terminal_replay_metadata(&TerminalReplayMetadata {
            rows: 24,
            cols: 80,
            retained_history_lines: 5,
        })
        .unwrap();
        let begin = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayBegin,
            slot: 4,
            payload: meta,
        });
        assert_eq!(begin.len(), 1);
        assert_eq!(begin[0].kind, "replayBegin");

        let chunk = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayData,
            slot: 4,
            payload: Bytes::from_static(b"hello "),
        });
        assert!(chunk.is_empty());

        // Duplicate registration for the exact same (slot, terminal_id) must be a no-op.
        bridge.register_slot(4, "term_same".to_owned());

        let chunk2 = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayData,
            slot: 4,
            payload: Bytes::from_static(b"world"),
        });
        assert!(chunk2.is_empty());

        let done = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayEnd,
            slot: 4,
            payload: Bytes::new(),
        });
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].kind, "replayComplete");
        assert_eq!(done[0].data.as_deref(), Some("hello world"));
    }

    #[test]
    fn rebinds_terminal_to_new_slot_after_reconnect_replay() {
        let mut bridge = TerminalSlotBridge::new("host_1".to_owned());
        bridge.register_slot(2, "term_reattach".to_owned());
        assert_eq!(bridge.slot_for_terminal("term_reattach"), Some(2));

        // Simulate reconnect assigning slot 7 to the surviving terminal ID.
        bridge.register_slot(7, "term_reattach".to_owned());
        assert_eq!(bridge.slot_for_terminal("term_reattach"), Some(7));

        // Old slot frames are ignored; new slot frames replay cleanly.
        assert!(
            bridge
                .ingest_binary_frame(TerminalStreamFrame {
                    opcode: TerminalStreamOpcode::Output,
                    slot: 2,
                    payload: Bytes::from_static(b"stale"),
                })
                .is_empty()
        );

        let meta = encode_terminal_replay_metadata(&TerminalReplayMetadata {
            rows: 24,
            cols: 80,
            retained_history_lines: 12,
        })
        .unwrap();
        let begin = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayBegin,
            slot: 7,
            payload: meta,
        });
        assert_eq!(begin[0].kind, "replayBegin");
        bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayData,
            slot: 7,
            payload: Bytes::from_static(b"surviving scrollback\r\n"),
        });
        let end = bridge.ingest_binary_frame(TerminalStreamFrame {
            opcode: TerminalStreamOpcode::ReplayEnd,
            slot: 7,
            payload: Bytes::new(),
        });
        assert_eq!(end[0].kind, "replayComplete");
        assert_eq!(end[0].data.as_deref(), Some("surviving scrollback\r\n"));
    }

    #[test]
    fn parses_terminal_command_output_response_and_last_exit_code() {
        let resp = serde_json::json!({
            "type": "lyrel.terminal.command_output.response",
            "payload": {
                "requestId": "req_1",
                "terminalId": "term_1",
                "output": "line1\nline2",
                "exitCode": 127,
                "running": false,
                "truncated": true
            }
        });
        assert_eq!(
            parse_terminal_command_output(&resp),
            TerminalCommandOutputDto {
                output: Some("line1\nline2".to_owned()),
                exit_code: Some(127),
                running: false,
                truncated: true,
            }
        );

        let empty_resp = serde_json::json!({
            "type": "lyrel.terminal.command_output.response",
            "payload": {
                "requestId": "req_2",
                "terminalId": "term_1",
                "running": false,
                "truncated": false
            }
        });
        assert_eq!(
            parse_terminal_command_output(&empty_resp),
            TerminalCommandOutputDto {
                output: None,
                exit_code: None,
                running: false,
                truncated: false,
            }
        );

        let info = parse_terminal_info(&serde_json::json!({
            "terminalId": "term_1",
            "title": "zsh",
            "rows": 24,
            "cols": 80,
            "createdAt": "2027-01-01T00:00:00.000Z",
            "alive": true,
            "latestRevision": 12,
            "activityState": "idle",
            "requiresAttention": true,
            "attentionReason": "finished",
            "lastExitCode": 42
        }));
        assert_eq!(info.last_exit_code, Some(42));
        assert_eq!(info.program_app, None);
        assert_eq!(info.blocked_kind, None);
        assert_eq!(info.progress, None);
        assert_eq!(info.status_message, None);
        assert_eq!(info.status_title, None);
    }

    #[test]
    fn parses_osc7501_program_status_summary_fields_on_info_and_activity_dtos() {
        let info = parse_terminal_info(&serde_json::json!({
            "terminalId": "term_ps",
            "title": "cargo",
            "rows": 24,
            "cols": 80,
            "createdAt": "2027-01-02T00:00:00.000Z",
            "alive": true,
            "latestRevision": 21,
            "activityState": "idle",
            "requiresAttention": true,
            "attentionReason": "needs_input",
            "programApp": "claude-code",
            "blockedKind": "permission",
            "progress": 64,
            "statusTitle": "Approve tool",
            "statusMessage": "Allow running cargo test?"
        }));
        assert_eq!(info.program_app.as_deref(), Some("claude-code"));
        assert_eq!(info.blocked_kind.as_deref(), Some("permission"));
        assert_eq!(info.progress, Some(64));
        assert_eq!(info.status_title.as_deref(), Some("Approve tool"));
        assert_eq!(
            info.status_message.as_deref(),
            Some("Allow running cargo test?")
        );

        let act = parse_terminal_activity(&serde_json::json!({
            "payload": {
                "terminalId": "term_ps",
                "activity": {
                    "terminalId": "term_ps",
                    "state": "working",
                    "requiresAttention": false,
                    "programApp": "cargo",
                    "progress": 100,
                    "statusTitle": "Workspace build",
                    "statusMessage": "Linking binary"
                }
            }
        }));
        assert_eq!(act.program_app.as_deref(), Some("cargo"));
        assert_eq!(act.blocked_kind, None);
        assert_eq!(act.progress, Some(100));
        assert_eq!(act.status_title.as_deref(), Some("Workspace build"));
        assert_eq!(act.status_message.as_deref(), Some("Linking binary"));

        // Out-of-range progress (> 100) is defensively ignored as None.
        let bad_prog = parse_terminal_info(&serde_json::json!({
            "terminalId": "term_bad",
            "progress": 150
        }));
        assert_eq!(bad_prog.progress, None);
    }
}
