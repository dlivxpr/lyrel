//! Dual physically separated terminal worker records (`<pid>.json` and `closing-<recordId>.json`),
//! identity-verified cleanup (`bootId` + `--record-id <recordId>`), and orphan self-exit rules.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::atomic_fs::{
    AtomicFsError, ensure_private_dir, read_file_with_retry, remove_file_with_retry,
    write_json_atomic,
};
use crate::framing::TerminalInfo;
use crate::versioning::{WorkerInventoryEntry, WorkerSlotState, classify_protocol_version};

/// Tolerance when comparing stamped `createdAt` against derived wall-clock boot instant (`5s`).
pub const BOOT_INSTANT_TOLERANCE_MS: i64 = 5_000;

/// Metadata describing how the running worker binary was launched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRuntimeInfo {
    /// Whether the worker is executing from a self-copied versioned directory.
    /// When `true`, `keepTerminals` across upgrades is supported on all platforms including Windows.
    pub copied: bool,
    /// Actual executable path of the running worker.
    pub executable_path: String,
    /// Self-copy versioned directory (`$LYREL_HOME/terminal-worker/<version>-<hash>`) when copied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_dir: Option<String>,
    /// On Windows, whether `CREATE_BREAKAWAY_FROM_JOB` succeeded on launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakaway_applied: Option<bool>,
}

/// Active worker record self-written by the worker to `$LYREL_HOME/terminal-worker/records/<pid>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRecord {
    /// Unique record ID matching the `--record-id <id>` command-line marker.
    pub record_id: String,
    /// Worker OS PID.
    pub pid: u32,
    /// Platform boot identifier when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// Creation timestamp (ISO-8601 UTC ms).
    pub created_at: String,
    /// Worker IPC protocol version.
    pub protocol_version: u32,
    /// Lyrel crate/binary version string.
    pub lyrel_version: String,
    /// Private local IPC endpoint (POSIX UDS path or Windows Named Pipe path).
    pub socket_path: String,
    /// Per-worker random handshake secret verified in constant time on `hello`.
    pub secret: String,
    /// Runtime execution metadata (including `copied`).
    pub runtime: WorkerRuntimeInfo,
    /// Current live terminals tracked by this worker.
    #[serde(default)]
    pub terminals: Vec<TerminalInfo>,
}

/// External closing marker written to `$LYREL_HOME/terminal-worker/records/closing-<recordId>.json`
/// when a forced kill leaves an unconfirmed process exit.
///
/// Physically isolated from `<pid>.json`; NEVER overwritten by the worker and NEVER re-adopted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosingRecord {
    /// Record ID matching the `--record-id <id>` command-line marker.
    pub record_id: String,
    /// Target worker OS PID.
    pub pid: u32,
    /// Platform boot identifier captured when the record was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// Original worker creation timestamp (ISO-8601 UTC ms).
    pub created_at: String,
    /// Reported protocol version when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<u32>,
    /// Lyrel version when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lyrel_version: Option<String>,
    /// Original IPC endpoint when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<String>,
    /// Why this record was transitioned to closing state.
    pub reason: String,
    /// Timestamp when the closing marker was written (ISO-8601 UTC ms).
    pub marked_closing_at: String,
}

/// Errors produced when reading, writing, or reaping worker records.
#[derive(Debug, Error)]
pub enum RecordError {
    /// Underlying IO error.
    #[error("worker record IO error: {0}")]
    Io(#[from] io::Error),
    /// Atomic filesystem error.
    #[error("worker record atomic FS error: {0}")]
    Atomic(#[from] AtomicFsError),
    /// JSON serialization/deserialization error.
    #[error("worker record JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// Invalid record ID containing unsafe path characters.
    #[error("invalid record id: {0}")]
    InvalidRecordId(String),
}

/// OS process inspection result for verifying record ownership before any cleanup or signaling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessInspection {
    /// Process currently exists with the captured command line (if observable).
    Alive {
        /// Raw process command line.
        command_line: Option<String>,
    },
    /// No process exists with that PID.
    NotFound,
    /// Inspection failed; caller must NOT retire or signal the process.
    Unverifiable(String),
}

/// Trait abstracting OS process lookup for deterministic identity-verification tests.
pub trait ProcessInspector {
    /// Inspects `pid` in the OS process table.
    fn inspect(&self, pid: u32) -> ProcessInspection;
    /// Current platform boot ID when available.
    fn current_boot_id(&self) -> Option<String>;
    /// Current OS uptime in milliseconds when available.
    fn uptime_ms(&self) -> Option<u64>;
    /// Current wall-clock timestamp in milliseconds since Unix epoch.
    fn now_ms(&self) -> i64;
}

/// Real OS process inspector for Windows and POSIX hosts.
pub struct SystemProcessInspector;

impl ProcessInspector for SystemProcessInspector {
    fn inspect(&self, pid: u32) -> ProcessInspection {
        inspect_os_process(pid)
    }

    fn current_boot_id(&self) -> Option<String> {
        current_boot_id()
    }

    fn uptime_ms(&self) -> Option<u64> {
        system_uptime_ms()
    }

    fn now_ms(&self) -> i64 {
        Utc::now().timestamp_millis()
    }
}

/// Outcome of verifying a record against the current boot and OS process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordIdentityStatus {
    /// Record belongs to this boot and live process command line carries exact `--record-id`.
    VerifiedAlive,
    /// Record was created during an earlier OS boot — retire without signaling.
    StaleBoot,
    /// Process no longer exists — retire without signaling.
    ProcessExited,
    /// PID is alive but lacks the matching `--record-id` marker (PID reuse) — retire without signaling.
    PidReusedOrMismatch,
    /// Could not verify process identity safely — retain record and do NOT signal.
    Unverifiable(String),
}

/// Result of reaping stale records under `$LYREL_HOME/terminal-worker/records/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReapReport {
    /// Record file names retired (deleted) without signaling.
    pub retired: Vec<String>,
    /// Surviving records occupying slots toward the 2-worker cap.
    pub surviving: Vec<WorkerInventoryEntry>,
    /// Self-copy directory paths referenced by surviving active records.
    pub referenced_copy_dirs: Vec<PathBuf>,
}

/// Inputs governing whether a running worker should self-exit as an orphan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrphanState {
    /// Whether `shutdown` RPC or `SIGTERM` has been received.
    pub shutdown_requested: bool,
    /// Whether the worker's own `<pid>.json` record file still exists.
    pub record_file_exists: bool,
    /// Whether the worker is draining as `previous` (`reported == N - 1`).
    pub draining: bool,
    /// Whether at least one controller completed the `hello` handshake.
    pub ever_connected: bool,
    /// Number of currently connected authenticated controllers.
    pub active_controllers: usize,
    /// Number of currently live PTY terminals.
    pub live_terminals: usize,
    /// Whether this worker ever spawned/owned at least one terminal.
    pub had_terminals: bool,
    /// Elapsed time since worker startup.
    pub elapsed_since_start: Duration,
    /// Configured first-connect timeout (`30s` default).
    pub first_connect_timeout: Duration,
}

/// Reason a worker chose to exit cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// Explicit `shutdown` control message or OS `SIGTERM`.
    ShutdownRequested,
    /// Worker's own `<pid>.json` record disappeared.
    RecordFileMissing,
    /// No controller connected before `FIRST_CONNECT_TIMEOUT` (`30s`).
    FirstConnectTimeout,
    /// Draining (`previous`) worker has zero remaining live terminals.
    DrainedEmpty,
    /// No controller connected and zero remaining live terminals.
    OrphanNoControllerNoTerminals,
}

/// Pure decision function encoding all worker orphan self-exit rules.
pub fn evaluate_orphan_exit(state: &OrphanState) -> Option<ExitReason> {
    if state.shutdown_requested {
        return Some(ExitReason::ShutdownRequested);
    }
    if !state.record_file_exists {
        return Some(ExitReason::RecordFileMissing);
    }
    if state.draining && state.had_terminals && state.live_terminals == 0 {
        return Some(ExitReason::DrainedEmpty);
    }
    if !state.ever_connected && state.live_terminals == 0 {
        if state.elapsed_since_start >= state.first_connect_timeout {
            return Some(ExitReason::FirstConnectTimeout);
        }
        return None;
    }
    if state.active_controllers == 0 && state.live_terminals == 0 {
        return Some(ExitReason::OrphanNoControllerNoTerminals);
    }
    None
}

/// Directory storing dual terminal worker records (`$LYREL_HOME/terminal-worker/records`).
pub fn records_dir(home: &Path) -> PathBuf {
    home.join("terminal-worker").join("records")
}

/// Path to the worker self-written active record (`<pid>.json`).
pub fn active_record_path(home: &Path, pid: u32) -> PathBuf {
    records_dir(home).join(format!("{pid}.json"))
}

/// Path to the externally written closing record (`closing-<recordId>.json`).
pub fn closing_record_path(home: &Path, record_id: &str) -> Result<PathBuf, RecordError> {
    validate_record_id(record_id)?;
    Ok(records_dir(home).join(format!("closing-{record_id}.json")))
}

/// Validates that `record_id` is safe to embed in filenames, Named Pipe names, and cmdline checks.
pub fn validate_record_id(record_id: &str) -> Result<(), RecordError> {
    if record_id.is_empty()
        || record_id.len() > 128
        || !record_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(RecordError::InvalidRecordId(record_id.to_owned()));
    }
    Ok(())
}

/// Generates a 32-byte cryptographically random secret encoded as 64 lowercase hex chars.
pub fn generate_secret() -> Result<String, io::Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let mut hex = String::with_capacity(64);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Returns the current ISO-8601 UTC timestamp with millisecond precision.
pub fn now_iso8601() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Atomically writes the worker's own `<pid>.json` record with owner-only permissions.
/// Never touches `closing-<recordId>.json`.
pub fn write_active_record(home: &Path, record: &WorkerRecord) -> Result<PathBuf, RecordError> {
    validate_record_id(&record.record_id)?;
    ensure_private_dir(&records_dir(home))?;
    let path = active_record_path(home, record.pid);
    write_json_atomic(&path, record)?;
    Ok(path)
}

/// Atomically writes an external `closing-<recordId>.json` marker with owner-only permissions.
pub fn write_closing_record(home: &Path, record: &ClosingRecord) -> Result<PathBuf, RecordError> {
    ensure_private_dir(&records_dir(home))?;
    let path = closing_record_path(home, &record.record_id)?;
    write_json_atomic(&path, record)?;
    Ok(path)
}

/// Creates a [`ClosingRecord`] from an existing [`WorkerRecord`] with an explicit reason.
pub fn closing_from_active(record: &WorkerRecord, reason: impl Into<String>) -> ClosingRecord {
    ClosingRecord {
        record_id: record.record_id.clone(),
        pid: record.pid,
        boot_id: record.boot_id.clone(),
        created_at: record.created_at.clone(),
        protocol_version: Some(record.protocol_version),
        lyrel_version: Some(record.lyrel_version.clone()),
        socket_path: Some(record.socket_path.clone()),
        reason: reason.into(),
        marked_closing_at: now_iso8601(),
    }
}

/// Reads an active `<pid>.json` record using Windows `250ms`/`10ms` transient retry.
pub fn read_active_record(home: &Path, pid: u32) -> Result<Option<WorkerRecord>, RecordError> {
    let path = active_record_path(home, pid);
    match read_file_with_retry(&path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(RecordError::Atomic(err)),
    }
}

/// Reads an external `closing-<recordId>.json` record using Windows `250ms`/`10ms` transient retry.
pub fn read_closing_record(
    home: &Path,
    record_id: &str,
) -> Result<Option<ClosingRecord>, RecordError> {
    let path = closing_record_path(home, record_id)?;
    match read_file_with_retry(&path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(AtomicFsError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(RecordError::Atomic(err)),
    }
}

/// Removes an active `<pid>.json` record if it still exists (retrying transient Windows locks).
pub fn remove_active_record(home: &Path, pid: u32) -> Result<(), RecordError> {
    remove_file_with_retry(&active_record_path(home, pid))?;
    Ok(())
}

/// Checks whether a command line contains contiguous `--record-id <record_id>` tokens.
///
/// Handles both unquoted and double/single-quoted argv representations and rejects partial
/// prefix/substring matches (e.g. `abc` does NOT match `abc123`).
pub fn has_cmdline_record_id(command_line: &str, record_id: &str) -> bool {
    let tokens = split_cmdline_tokens(command_line);
    tokens
        .windows(2)
        .any(|w| w[0] == "--record-id" && w[1] == record_id)
}

fn split_cmdline_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => current.push(ch),
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Determines whether a stamped timestamp belongs to the current OS boot.
pub fn written_during_this_boot(
    created_at: &str,
    record_boot_id: Option<&str>,
    now_ms: i64,
    uptime_ms: Option<u64>,
    current_boot_id: Option<&str>,
) -> bool {
    if let (Some(rec_id), Some(cur_id)) = (record_boot_id, current_boot_id)
        && !rec_id.is_empty()
        && !cur_id.is_empty()
    {
        return rec_id == cur_id;
    }
    let Some(uptime_ms) = uptime_ms else {
        return true;
    };
    let Ok(parsed) = DateTime::parse_from_rfc3339(created_at) else {
        return false;
    };
    let stamped_ms = parsed.timestamp_millis();
    let boot_instant_ms = now_ms.saturating_sub(uptime_ms as i64);
    stamped_ms >= boot_instant_ms.saturating_sub(BOOT_INSTANT_TOLERANCE_MS)
}

/// Verifies a record's `bootId` + live PID + `--record-id <recordId>` marker before cleanup or signaling.
pub fn verify_record_identity(
    record_id: &str,
    pid: u32,
    created_at: &str,
    record_boot_id: Option<&str>,
    inspector: &dyn ProcessInspector,
) -> RecordIdentityStatus {
    if pid == 0 {
        return RecordIdentityStatus::ProcessExited;
    }
    if !written_during_this_boot(
        created_at,
        record_boot_id,
        inspector.now_ms(),
        inspector.uptime_ms(),
        inspector.current_boot_id().as_deref(),
    ) {
        return RecordIdentityStatus::StaleBoot;
    }
    match inspector.inspect(pid) {
        ProcessInspection::NotFound => RecordIdentityStatus::ProcessExited,
        ProcessInspection::Unverifiable(reason) => RecordIdentityStatus::Unverifiable(reason),
        ProcessInspection::Alive {
            command_line: Some(cmdline),
        } => {
            if has_cmdline_record_id(&cmdline, record_id) {
                RecordIdentityStatus::VerifiedAlive
            } else {
                RecordIdentityStatus::PidReusedOrMismatch
            }
        }
        ProcessInspection::Alive { command_line: None } => RecordIdentityStatus::Unverifiable(
            format!("unable to read command line for alive PID {pid}"),
        ),
    }
}

/// Scans `$LYREL_HOME/terminal-worker/records/`, retiring stale/exited/PID-reused records
/// **without sending any signal**, and returns the surviving inventory for version/cap checks.
pub fn reap_stale_records(
    home: &Path,
    current_protocol_version: u32,
    inspector: &dyn ProcessInspector,
) -> Result<ReapReport, RecordError> {
    let dir = records_dir(home);
    let mut retired = Vec::new();
    let mut surviving = Vec::new();
    let mut referenced_copy_dirs = Vec::new();

    let entries = match fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ReapReport {
                retired,
                surviving,
                referenced_copy_dirs,
            });
        }
        Err(err) => return Err(RecordError::Io(err)),
    };

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        if !file_name.ends_with(".json") {
            continue;
        }

        if file_name.starts_with("closing-") {
            match read_file_with_retry(&path)
                .ok()
                .and_then(|b| serde_json::from_slice::<ClosingRecord>(&b).ok())
            {
                Some(rec) => {
                    let status = verify_record_identity(
                        &rec.record_id,
                        rec.pid,
                        &rec.created_at,
                        rec.boot_id.as_deref(),
                        inspector,
                    );
                    if matches!(
                        status,
                        RecordIdentityStatus::StaleBoot
                            | RecordIdentityStatus::ProcessExited
                            | RecordIdentityStatus::PidReusedOrMismatch
                    ) {
                        let _ = remove_file_with_retry(&path);
                        retired.push(file_name);
                    } else {
                        surviving.push(WorkerInventoryEntry {
                            file_name,
                            record_id: Some(rec.record_id),
                            pid: Some(rec.pid),
                            state: WorkerSlotState::Closing,
                        });
                    }
                }
                None => {
                    // Unparseable closing record still occupies a cap slot until inspected/cleaned manually.
                    surviving.push(WorkerInventoryEntry {
                        file_name,
                        record_id: None,
                        pid: None,
                        state: WorkerSlotState::Closing,
                    });
                }
            }
            continue;
        }

        // Active `<pid>.json` record.
        match read_file_with_retry(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<WorkerRecord>(&b).ok())
        {
            Some(rec) => {
                let status = verify_record_identity(
                    &rec.record_id,
                    rec.pid,
                    &rec.created_at,
                    rec.boot_id.as_deref(),
                    inspector,
                );
                if matches!(
                    status,
                    RecordIdentityStatus::StaleBoot
                        | RecordIdentityStatus::ProcessExited
                        | RecordIdentityStatus::PidReusedOrMismatch
                ) {
                    let _ = remove_file_with_retry(&path);
                    retired.push(file_name);
                } else {
                    if let Some(copy_dir) = rec.runtime.copy_dir.as_deref() {
                        referenced_copy_dirs.push(PathBuf::from(copy_dir));
                    }
                    let class = classify_protocol_version(
                        Some(rec.protocol_version),
                        current_protocol_version,
                    );
                    let state = match status {
                        RecordIdentityStatus::VerifiedAlive => WorkerSlotState::Active(class),
                        _ => WorkerSlotState::Unreachable,
                    };
                    surviving.push(WorkerInventoryEntry {
                        file_name,
                        record_id: Some(rec.record_id),
                        pid: Some(rec.pid),
                        state,
                    });
                }
            }
            None => {
                // Corrupt/unknown record must NOT be silently discarded; it counts toward the 2-worker cap.
                surviving.push(WorkerInventoryEntry {
                    file_name,
                    record_id: None,
                    pid: None,
                    state: WorkerSlotState::Unknown,
                });
            }
        }
    }

    Ok(ReapReport {
        retired,
        surviving,
        referenced_copy_dirs,
    })
}

/// Returns the platform boot identifier on Linux/macOS when available.
pub fn current_boot_id() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Returns system uptime in milliseconds when supported.
pub fn system_uptime_ms() -> Option<u64> {
    #[cfg(windows)]
    {
        // SAFETY: `GetTickCount64` has no preconditions and returns uptime in ms.
        Some(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
    }
    #[cfg(target_os = "linux")]
    {
        let content = fs::read_to_string("/proc/uptime").ok()?;
        let secs_str = content.split_whitespace().next()?;
        let secs: f64 = secs_str.parse().ok()?;
        Some((secs * 1000.0) as u64)
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `ts` is a valid output buffer.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } == 0 {
            Some((ts.tv_sec as u64) * 1000 + (ts.tv_nsec as u64) / 1_000_000)
        } else {
            None
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// Checks whether a process with `pid` is currently running.
pub fn is_pid_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: Signal `0` probes existence without delivering a signal.
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return true;
        }
        matches!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM))
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: Minimal query rights.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            return io::Error::last_os_error().raw_os_error() == Some(5);
        }
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        unsafe { CloseHandle(handle) };
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

fn inspect_os_process(pid: u32) -> ProcessInspection {
    if pid == 0 {
        return ProcessInspection::NotFound;
    }
    #[cfg(unix)]
    {
        let output = match Command::new("ps")
            .args(["-ww", "-p", &pid.to_string(), "-o", "command="])
            .output()
        {
            Ok(out) => out,
            Err(err) => return ProcessInspection::Unverifiable(err.to_string()),
        };
        if !output.status.success() {
            return ProcessInspection::NotFound;
        }
        let cmdline = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        ProcessInspection::Alive {
            command_line: if cmdline.is_empty() {
                None
            } else {
                Some(cmdline)
            },
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: Minimal query rights to inspect exit state.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            let err = io::Error::last_os_error();
            return if err.raw_os_error() == Some(87 /* ERROR_INVALID_PARAMETER */) {
                ProcessInspection::NotFound
            } else {
                ProcessInspection::Unverifiable(err.to_string())
            };
        }
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        unsafe { CloseHandle(handle) };
        if ok == 0 || exit_code != STILL_ACTIVE as u32 {
            return ProcessInspection::NotFound;
        }
        let command_line = query_windows_command_line(pid);
        ProcessInspection::Alive { command_line }
    }
    #[cfg(not(any(unix, windows)))]
    {
        ProcessInspection::Unverifiable("unsupported platform".to_owned())
    }
}

#[cfg(windows)]
fn query_windows_command_line(pid: u32) -> Option<String> {
    let sys_root = std::env::var("SystemRoot")
        .or_else(|_| std::env::var("SYSTEMROOT"))
        .unwrap_or_else(|_| r"C:\Windows".to_owned());
    let ps_exe = Path::new(&sys_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let script = format!(
        "(Get-CimInstance Win32_Process -Filter 'ProcessId = {pid}' -ErrorAction SilentlyContinue).CommandLine"
    );
    let output = Command::new(ps_exe)
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}
