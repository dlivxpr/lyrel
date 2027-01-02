//! Managed child process ledger and non-blocking background orphan reaper.
//!
//! Spawns exclusively with `shell: false`, never mutates child environments with daemon proxy
//! settings, verifies PID + start time + contiguous command-line identity before terminating,
//! and keeps future **Terminal workers** outside any daemon kill-on-close Job Object.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::atomic_fs::{AtomicFsError, read_file_with_retry, write_json_atomic};
use crate::paths::managed_processes_dir;
use crate::pid_lock::is_pid_running;

/// Graceful termination window before escalating to force kill (`5s`).
pub const GRACEFUL_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// Force termination window after graceful timeout expires (`1s`).
pub const FORCE_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Distinguishes ordinary helper processes from detached **Terminal workers**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManagedProcessKind {
    /// Helper child process owned by a provider or daemon subsystem.
    ManagedHelper,
    /// Detached **Terminal worker** that survives daemon restarts/crashes/upgrades.
    TerminalWorker,
}

/// Logical owner tag recorded on a managed process entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessOwner {
    /// Provider or subsystem identifier.
    pub provider: String,
    /// Process role within `provider`.
    pub kind: String,
}

/// Snapshot of a live OS process used for identity verification before termination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedProcessSnapshot {
    /// OS process ID.
    pub pid: u32,
    /// Process command line when observable.
    pub command_line: Option<String>,
    /// Process creation timestamp (exact string from OS inspection) when observable.
    pub started_at: Option<String>,
}

/// Result of inspecting a recorded PID in the OS process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedProcessInspection {
    /// Process currently exists with the captured identity snapshot.
    Alive(ManagedProcessSnapshot),
    /// No process exists with that PID.
    NotFound,
    /// Inspection failed; caller must keep the record and retry later.
    Error(String),
}

/// Input parameters for recording a spawned managed process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedProcessRecordInput {
    /// Logical owner.
    pub owner: ProcessOwner,
    /// Helper vs. detached **Terminal worker**.
    pub kind: ManagedProcessKind,
    /// Spawned OS PID.
    pub pid: u32,
    /// Executable path or name.
    pub command: String,
    /// Verbatim argv passed with `shell: false`.
    pub args: Vec<String>,
}

/// Persisted ledger record stored under `$LYREL_HOME/runtime/managed-processes/<id>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagedProcessRecord {
    /// Unique record identifier (UUID).
    pub id: String,
    /// Logical owner.
    pub owner: ProcessOwner,
    /// Helper vs. detached **Terminal worker**.
    pub kind: ManagedProcessKind,
    /// Spawned OS PID.
    pub pid: u32,
    /// Executable path or name.
    pub command: String,
    /// Verbatim argv passed with `shell: false`.
    pub args: Vec<String>,
    /// Always `false` for **Terminal workers** (never bound to a daemon kill-on-close Job Object).
    pub in_daemon_kill_job: bool,
    /// Captured process identity snapshot at record time.
    pub identity: ProcessIdentity,
    /// Record creation timestamp (ISO-8601 UTC).
    pub created_at: String,
}

/// Stored identity attributes matched during orphan reaping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessIdentity {
    /// Observed command line.
    pub command_line: Option<String>,
    /// Observed OS creation timestamp.
    pub started_at: Option<String>,
}

/// Termination parameters passed to [`ProcessTerminator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminateRequest {
    /// Target process ID.
    pub pid: u32,
    /// Graceful wait before force kill (`5s`).
    pub graceful_timeout: Duration,
    /// Force kill wait (`1s`).
    pub force_timeout: Duration,
}

/// Summary of an inspection/reap error for one ledger record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReapError {
    /// Record ID.
    pub id: String,
    /// PID associated with the record.
    pub pid: u32,
    /// Failure description.
    pub message: String,
}

/// Outcome counters produced by [`ManagedProcessLedger::reap_stale`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReapResult {
    /// Total ledger entries examined.
    pub checked: usize,
    /// Entries whose PID no longer existed.
    pub dead: usize,
    /// Entries whose PID was reused by a different process (removed without killing).
    pub mismatched: usize,
    /// Entries deleted from the ledger.
    pub removed: usize,
    /// Verified orphan processes terminated and deleted.
    pub terminated: usize,
    /// Entries preserved due to inspection or termination failure.
    pub errors: Vec<ReapError>,
}

/// OS process inspection abstraction enabling deterministic testing.
pub trait ProcessTable: Send + Sync {
    /// Inspects `pid` and returns its live snapshot, absence, or inspection error.
    fn inspect(&self, pid: u32) -> ManagedProcessInspection;
}

/// Process termination abstraction (`5s` graceful -> `1s` force).
pub trait ProcessTerminator: Send + Sync {
    /// Terminates `req.pid`; returns `Ok(true)` if forced kill was required.
    fn terminate(&self, req: &TerminateRequest) -> Result<bool, String>;
}

/// Errors raised by ledger persistence operations.
#[derive(Debug, Error)]
pub enum LedgerError {
    /// Atomic write error.
    #[error("managed process ledger write failed: {0}")]
    Atomic(#[from] AtomicFsError),
    /// Invalid record ID rejected to prevent path traversal.
    #[error("invalid managed process record id: {0}")]
    InvalidId(String),
    /// Daemon shutdown is already in progress.
    #[error("daemon is shutting down")]
    ShuttingDown,
}

/// File-backed ledger of managed child processes under `$LYREL_HOME/runtime/managed-processes`.
pub struct ManagedProcessLedger {
    dir: PathBuf,
    process_table: Arc<dyn ProcessTable>,
    terminator: Arc<dyn ProcessTerminator>,
    shutting_down: AtomicBool,
    helper_jobs: Mutex<HashMap<String, HelperJobObject>>,
}

#[cfg(windows)]
pub(crate) struct HelperJobObject {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
// SAFETY: A Windows Job Object HANDLE is thread-safe and valid until CloseHandle in Drop.
unsafe impl Send for HelperJobObject {}
#[cfg(windows)]
unsafe impl Sync for HelperJobObject {}

#[cfg(windows)]
impl HelperJobObject {
    pub(crate) fn attach(pid: u32) -> Option<Self> {
        use std::mem::size_of;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        if pid == 0 {
            return None;
        }
        // SAFETY: Creates an unnamed kill-on-close Job Object and assigns the spawned helper PID.
        // Any child/grandchild (e.g. `opencode.exe` -> `cmd\git.exe` -> `mingw64\bin\git.exe`)
        // inherits membership even if intermediate shim wrappers exit early.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set_ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if set_ok == 0 {
                CloseHandle(job);
                return None;
            }
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, proc);
            CloseHandle(proc);
            if assigned == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self { handle: job })
        }
    }

    pub(crate) fn terminate_and_close(mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.handle.is_null() {
            // SAFETY: Valid job handle owned exclusively by `self`.
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(windows)]
impl Drop for HelperJobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        if !self.handle.is_null() {
            // SAFETY: Valid job handle owned exclusively by `self`.
            unsafe {
                let _ = TerminateJobObject(self.handle, 1);
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(not(windows))]
pub(crate) struct HelperJobObject;

#[cfg(not(windows))]
impl HelperJobObject {
    pub(crate) fn attach(_pid: u32) -> Option<Self> {
        None
    }

    pub(crate) fn terminate_and_close(self) {}
}

impl Drop for ManagedProcessLedger {
    fn drop(&mut self) {
        if let Ok(mut jobs) = self.helper_jobs.lock() {
            for (_, job) in jobs.drain() {
                job.terminate_and_close();
            }
        }
    }
}

impl ManagedProcessLedger {
    /// Creates a ledger rooted at `$LYREL_HOME/runtime/managed-processes`.
    pub fn new(
        home: &Path,
        process_table: Arc<dyn ProcessTable>,
        terminator: Arc<dyn ProcessTerminator>,
    ) -> Self {
        Self {
            dir: managed_processes_dir(home),
            process_table,
            terminator,
            shutting_down: AtomicBool::new(false),
            helper_jobs: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the `$LYREL_HOME` directory associated with this ledger when derivable.
    pub fn home_dir(&self) -> Option<&Path> {
        self.dir.parent().and_then(Path::parent)
    }

    /// Terminates and removes any kernel Job Object bound to `id` (no-op for `TerminalWorker`).
    pub fn terminate_helper_job(&self, id: &str) {
        if let Some(job) = self
            .helper_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id)
        {
            job.terminate_and_close();
        }
    }

    /// Marks the ledger as shutting down so no new managed helper processes can register.
    pub fn begin_shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
    }

    /// Creates a ledger wired to the host OS process table and terminator.
    pub fn system(home: &Path) -> Self {
        Self::new(
            home,
            Arc::new(SystemProcessTable),
            Arc::new(SystemProcessTerminator),
        )
    }

    /// Returns `true` once daemon shutdown has begun (`begin_shutdown` / `shutdown_helpers`).
    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    /// Builds a `shell: false` [`Command`] without mutating environment with daemon proxy config.
    pub fn build_command(&self, program: &str, args: &[String]) -> Command {
        let mut cmd = Command::new(program);
        cmd.args(args);
        cmd
    }

    /// Immediately records a Lyrel-spawned long-lived provider helper process so it is visible in
    /// the ledger for crash recovery and shutdown cleanup.
    ///
    /// Never call this for reused external services that Lyrel did not spawn.
    pub fn register_helper(
        &self,
        provider: &str,
        kind: &str,
        pid: u32,
        command: &str,
        args: &[String],
    ) -> Result<ManagedProcessRecord, LedgerError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(LedgerError::ShuttingDown);
        }
        // Attach the kernel Job Object BEFORE `self.record()` (which may spawn OS process
        // inspection) so descendants spawned right after helper startup inherit job membership.
        let maybe_job = HelperJobObject::attach(pid);
        let rec = match self.record(ManagedProcessRecordInput {
            owner: ProcessOwner {
                provider: provider.to_owned(),
                kind: kind.to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid,
            command: command.to_owned(),
            args: args.to_vec(),
        }) {
            Ok(rec) => rec,
            Err(err) => {
                if let Some(job) = maybe_job {
                    job.terminate_and_close();
                }
                return Err(err);
            }
        };
        if self.shutting_down.load(Ordering::Acquire) {
            if let Some(job) = maybe_job {
                job.terminate_and_close();
            }
            let _ = self.remove(&rec.id);
            return Err(LedgerError::ShuttingDown);
        }
        if let Some(job) = maybe_job {
            self.helper_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(rec.id.clone(), job);
        }
        Ok(rec)
    }

    /// Persists a newly spawned process record atomically, capturing its OS identity snapshot.
    pub fn record(
        &self,
        input: ManagedProcessRecordInput,
    ) -> Result<ManagedProcessRecord, LedgerError> {
        let inspection = self.process_table.inspect(input.pid);
        let (command_line, started_at) = match inspection {
            ManagedProcessInspection::Alive(snap) => (snap.command_line, snap.started_at),
            ManagedProcessInspection::NotFound | ManagedProcessInspection::Error(_) => (None, None),
        };
        let record = ManagedProcessRecord {
            id: Uuid::new_v4().to_string(),
            owner: input.owner,
            kind: input.kind,
            pid: input.pid,
            command: input.command,
            args: input.args,
            // Never bind daemon-managed kill-on-close Job Objects to helper/terminal workers.
            in_daemon_kill_job: false,
            identity: ProcessIdentity {
                command_line,
                started_at,
            },
            created_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        };
        let path = self.record_path(&record.id)?;
        write_json_atomic(&path, &record)?;
        Ok(record)
    }

    /// Removes a record by ID (ignores `NotFound`) and closes any helper Job Object.
    pub fn remove(&self, id: &str) -> Result<(), LedgerError> {
        self.terminate_helper_job(id);
        let path = self.record_path(id)?;
        let _ = fs::remove_file(path);
        Ok(())
    }

    /// Lists all readable ledger records.
    pub fn list(&self) -> Vec<ManagedProcessRecord> {
        self.read_entries().into_iter().map(|(_, r)| r).collect()
    }

    /// Reaps stale managed helper orphans after strict PID + start-time + command-line verification.
    ///
    /// Detached **Terminal worker** records are never killed automatically by this helper reaper.
    pub fn reap_stale(&self) -> ReapResult {
        let mut result = ReapResult::default();
        for (path, record) in self.read_entries() {
            result.checked += 1;

            // Terminal workers survive daemon restarts/upgrades by design.
            if record.kind == ManagedProcessKind::TerminalWorker {
                continue;
            }

            match self.process_table.inspect(record.pid) {
                ManagedProcessInspection::NotFound => {
                    let _ = fs::remove_file(&path);
                    result.dead += 1;
                    result.removed += 1;
                }
                ManagedProcessInspection::Error(message) => {
                    result.errors.push(ReapError {
                        id: record.id,
                        pid: record.pid,
                        message,
                    });
                }
                ManagedProcessInspection::Alive(snapshot) => {
                    if !process_identity_matches(&record, &snapshot) {
                        let _ = fs::remove_file(&path);
                        result.mismatched += 1;
                        result.removed += 1;
                        continue;
                    }
                    let req = TerminateRequest {
                        pid: record.pid,
                        graceful_timeout: GRACEFUL_SHUTDOWN_TIMEOUT,
                        force_timeout: FORCE_SHUTDOWN_TIMEOUT,
                    };
                    match self.terminator.terminate(&req) {
                        Ok(_forced) => {
                            let _ = fs::remove_file(&path);
                            result.terminated += 1;
                            result.removed += 1;
                        }
                        Err(message) => {
                            result.errors.push(ReapError {
                                id: record.id,
                                pid: record.pid,
                                message,
                            });
                        }
                    }
                }
            }
        }
        result
    }

    /// Marks the ledger as shutting down and terminates every verified `ManagedHelper`
    /// process (and its descendant process tree) while leaving `TerminalWorker` processes untouched.
    pub fn shutdown_helpers(&self) -> ReapResult {
        self.shutting_down.store(true, Ordering::Release);
        let mut result = ReapResult::default();
        for (path, record) in self.read_entries() {
            if record.kind == ManagedProcessKind::TerminalWorker {
                continue;
            }
            result.checked += 1;
            let bound_job = self
                .helper_jobs
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&record.id);
            if let Some(job) = bound_job {
                let req = TerminateRequest {
                    pid: record.pid,
                    graceful_timeout: Duration::from_millis(50),
                    force_timeout: FORCE_SHUTDOWN_TIMEOUT,
                };
                let term_res = self.terminator.terminate(&req);
                job.terminate_and_close();
                let _ = fs::remove_file(&path);
                match term_res {
                    Ok(_) => {
                        result.terminated += 1;
                        result.removed += 1;
                    }
                    Err(message) => {
                        result.removed += 1;
                        result.errors.push(ReapError {
                            id: record.id,
                            pid: record.pid,
                            message,
                        });
                    }
                }
                continue;
            }
            match self.process_table.inspect(record.pid) {
                ManagedProcessInspection::NotFound => {
                    let _ = fs::remove_file(&path);
                    result.dead += 1;
                    result.removed += 1;
                }
                ManagedProcessInspection::Error(message) => {
                    result.errors.push(ReapError {
                        id: record.id,
                        pid: record.pid,
                        message,
                    });
                }
                ManagedProcessInspection::Alive(snapshot) => {
                    if !process_identity_matches(&record, &snapshot) {
                        let _ = fs::remove_file(&path);
                        result.mismatched += 1;
                        result.removed += 1;
                        continue;
                    }
                    let req = TerminateRequest {
                        pid: record.pid,
                        graceful_timeout: Duration::from_millis(100),
                        force_timeout: FORCE_SHUTDOWN_TIMEOUT,
                    };
                    match self.terminator.terminate(&req) {
                        Ok(_forced) => {
                            let _ = fs::remove_file(&path);
                            result.terminated += 1;
                            result.removed += 1;
                        }
                        Err(message) => {
                            result.errors.push(ReapError {
                                id: record.id,
                                pid: record.pid,
                                message,
                            });
                        }
                    }
                }
            }
        }
        let leftover_jobs: Vec<HelperJobObject> = self
            .helper_jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, j)| j)
            .collect();
        for job in leftover_jobs {
            job.terminate_and_close();
        }
        result
    }

    /// Spawns a non-blocking background thread to reap stale managed helper orphans.
    pub fn spawn_background_reaper(self: Arc<Self>) -> JoinHandle<ReapResult> {
        thread::Builder::new()
            .name("lyrel-orphan-reaper".to_owned())
            .spawn(move || self.reap_stale())
            .expect("spawn lyrel-orphan-reaper thread")
    }

    fn record_path(&self, id: &str) -> Result<PathBuf, LedgerError> {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(LedgerError::InvalidId(id.to_owned()));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    fn read_entries(&self) -> Vec<(PathBuf, ManagedProcessRecord)> {
        let Ok(read_dir) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        for entry in read_dir.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(bytes) = read_file_with_retry(&path) else {
                continue;
            };
            // A single corrupt file must not abort reaping remaining leftovers.
            if let Ok(record) = serde_json::from_slice::<ManagedProcessRecord>(&bytes) {
                entries.push((path, record));
            }
        }
        entries
    }
}

/// Checks whether a live OS snapshot matches a recorded helper process.
pub fn process_identity_matches(
    record: &ManagedProcessRecord,
    snapshot: &ManagedProcessSnapshot,
) -> bool {
    if let (Some(rec_start), Some(snap_start)) = (
        record.identity.started_at.as_deref(),
        snapshot.started_at.as_deref(),
    ) {
        if rec_start != snap_start {
            return false;
        }
        return match snapshot.command_line.as_deref() {
            Some(cmd) => command_line_matches_record(record, cmd),
            None => true,
        };
    }

    if let (Some(rec_cmd), Some(snap_cmd)) = (
        record.identity.command_line.as_deref(),
        snapshot.command_line.as_deref(),
    ) {
        return normalize_command_line(rec_cmd) == normalize_command_line(snap_cmd);
    }

    snapshot
        .command_line
        .as_deref()
        .is_some_and(|cmd| command_line_matches_record(record, cmd))
}

fn command_line_matches_record(record: &ManagedProcessRecord, command_line: &str) -> bool {
    let normalized = normalize_command_line(command_line);
    let cmd_base = Path::new(&record.command)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| record.command.clone());
    let mut parts = Vec::with_capacity(1 + record.args.len());
    parts.push(cmd_base);
    parts.extend(record.args.iter().cloned());
    normalized.contains(&normalize_command_line(&parts.join(" ")))
}

fn normalize_command_line(line: &str) -> String {
    line.replace('"', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

/// Host OS process table implementation (`ps` on POSIX; `GetProcessTimes` + CIM PowerShell on Windows).
pub struct SystemProcessTable;

impl ProcessTable for SystemProcessTable {
    fn inspect(&self, pid: u32) -> ManagedProcessInspection {
        if pid == 0 {
            return ManagedProcessInspection::NotFound;
        }
        #[cfg(unix)]
        {
            inspect_posix(pid)
        }
        #[cfg(windows)]
        {
            inspect_windows(pid)
        }
        #[cfg(not(any(unix, windows)))]
        {
            ManagedProcessInspection::Error("unsupported platform".to_owned())
        }
    }
}

#[cfg(unix)]
fn inspect_posix(pid: u32) -> ManagedProcessInspection {
    const POSIX_LSTART_WIDTH: usize = 24;
    let output = match Command::new("ps")
        .args([
            "-ww",
            "-p",
            &pid.to_string(),
            "-o",
            "lstart=",
            "-o",
            "command=",
        ])
        .output()
    {
        Ok(out) => out,
        Err(err) => return ManagedProcessInspection::Error(err.to_string()),
    };
    if !output.status.success() {
        return ManagedProcessInspection::NotFound;
    }
    let line = String::from_utf8_lossy(&output.stdout);
    let trimmed = line.trim_end();
    if trimmed.is_empty() {
        return ManagedProcessInspection::NotFound;
    }
    let split_at = trimmed.len().min(POSIX_LSTART_WIDTH);
    let started_at = trimmed[..split_at].trim();
    let command_line = trimmed[split_at..].trim();
    ManagedProcessInspection::Alive(ManagedProcessSnapshot {
        pid,
        command_line: if command_line.is_empty() {
            None
        } else {
            Some(command_line.to_owned())
        },
        started_at: if started_at.is_empty() {
            None
        } else {
            Some(started_at.to_owned())
        },
    })
}

#[cfg(windows)]
fn inspect_windows(pid: u32) -> ManagedProcessInspection {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: Queries process lifetime and exit code with minimal access rights.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        let err = std::io::Error::last_os_error();
        return if err.raw_os_error() == Some(87 /* ERROR_INVALID_PARAMETER */) {
            ManagedProcessInspection::NotFound
        } else {
            ManagedProcessInspection::Error(err.to_string())
        };
    }

    let mut exit_code: u32 = 0;
    let code_ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
    if code_ok == 0 || exit_code != STILL_ACTIVE as u32 {
        unsafe { CloseHandle(handle) };
        return ManagedProcessInspection::NotFound;
    }

    let mut creation = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let mut exit_ft = creation;
    let mut kernel_ft = creation;
    let mut user_ft = creation;
    let times_ok = unsafe {
        GetProcessTimes(
            handle,
            &mut creation,
            &mut exit_ft,
            &mut kernel_ft,
            &mut user_ft,
        )
    };

    let started_at = if times_ok != 0 {
        let ticks = ((creation.dwHighDateTime as u64) << 32) | (creation.dwLowDateTime as u64);
        Some(format!("win-filetime:{ticks}"))
    } else {
        None
    };

    let command_line = query_windows_command_line_ntdll(handle);
    unsafe { CloseHandle(handle) };

    let command_line = command_line.or_else(|| query_windows_command_line_powershell(pid));
    ManagedProcessInspection::Alive(ManagedProcessSnapshot {
        pid,
        command_line,
        started_at,
    })
}

#[cfg(windows)]
fn query_windows_command_line_ntdll(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> Option<String> {
    use core::ffi::c_void;
    use windows_sys::Win32::Foundation::UNICODE_STRING;

    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_SUCCESS: i32 = 0;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(
            process_handle: windows_sys::Win32::Foundation::HANDLE,
            process_information_class: u32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    let mut buf_bytes: Vec<u8> = vec![0u8; 2048];
    let mut ret_len: u32 = 0;
    for _ in 0..3 {
        // SAFETY: `handle` is an open `PROCESS_QUERY_LIMITED_INFORMATION` handle and `buf_bytes`
        // is writable for `buf_bytes.len()` bytes. Aligned via `u64` copy for `UNICODE_STRING`.
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf_bytes.as_mut_ptr().cast(),
                buf_bytes.len() as u32,
                &raw mut ret_len,
            )
        };
        if status == STATUS_SUCCESS {
            if buf_bytes.len() < std::mem::size_of::<UNICODE_STRING>() {
                return None;
            }
            // SAFETY: `buf_bytes` begins with `UNICODE_STRING` populated by `NtQueryInformationProcess`.
            let us: UNICODE_STRING = unsafe { std::ptr::read_unaligned(buf_bytes.as_ptr().cast()) };
            if us.Length == 0 || us.Buffer.is_null() {
                return None;
            }
            let buf_start = buf_bytes.as_ptr() as usize;
            let buf_end = buf_start + buf_bytes.len();
            let str_addr = us.Buffer as usize;
            let byte_len = us.Length as usize;
            if str_addr < buf_start || str_addr.saturating_add(byte_len) > buf_end {
                return None;
            }
            let offset = str_addr - buf_start;
            let raw_slice = &buf_bytes[offset..offset + byte_len];
            let utf16: Vec<u16> = raw_slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
                .collect();
            let text = String::from_utf16_lossy(&utf16).trim().to_owned();
            return if text.is_empty() { None } else { Some(text) };
        }
        if (status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL)
            && ret_len as usize > buf_bytes.len()
            && (ret_len as usize) <= 1024 * 1024
        {
            buf_bytes.resize(ret_len as usize, 0);
            continue;
        }
        return None;
    }
    None
}

#[cfg(windows)]
fn query_windows_command_line_powershell(pid: u32) -> Option<String> {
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
    let mut cmd = Command::new(ps_exe);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

/// Host OS process terminator implementing `5s` graceful -> `1s` force shutdown.
pub struct SystemProcessTerminator;

impl ProcessTerminator for SystemProcessTerminator {
    fn terminate(&self, req: &TerminateRequest) -> Result<bool, String> {
        if !is_pid_running(req.pid) {
            return Ok(false);
        }

        #[cfg(unix)]
        {
            // SAFETY: Sends SIGTERM to verified orphan PID.
            unsafe {
                libc::kill(req.pid as libc::pid_t, libc::SIGTERM);
            }
            if wait_for_exit(req.pid, req.graceful_timeout) {
                return Ok(false);
            }
            // SAFETY: Escalates to SIGKILL after graceful timeout expired.
            unsafe {
                libc::kill(req.pid as libc::pid_t, libc::SIGKILL);
            }
            if wait_for_exit(req.pid, req.force_timeout) {
                return Ok(true);
            }
            Err(format!("process {} did not exit after SIGKILL", req.pid))
        }

        #[cfg(windows)]
        {
            // Kill the entire process tree first (`taskkill /T /F`) so Windows shim launchers
            // (e.g. Bun/Scoop `opencode.exe` -> `@opencode/cli/bin/opencode.exe`) cannot leave
            // descendant processes holding pipes or files after the direct PID exits.
            let mut taskkill = Command::new("taskkill.exe");
            taskkill
                .args(["/PID", &req.pid.to_string(), "/T", "/F"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                taskkill.creation_flags(CREATE_NO_WINDOW);
            }
            let _ = taskkill.status();
            if wait_for_exit(req.pid, req.force_timeout.min(Duration::from_millis(500))) {
                return Ok(true);
            }

            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_TERMINATE, TerminateProcess,
            };
            // SAFETY: Terminates the identity-verified orphan PID.
            let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, req.pid) };
            if handle.is_null() {
                if !is_pid_running(req.pid) {
                    return Ok(false);
                }
                return Err(std::io::Error::last_os_error().to_string());
            }
            let ok = unsafe { TerminateProcess(handle, 1) };
            unsafe { CloseHandle(handle) };
            if ok == 0 && is_pid_running(req.pid) {
                return Err(std::io::Error::last_os_error().to_string());
            }
            if wait_for_exit(req.pid, req.force_timeout) {
                return Ok(true);
            }
            Err(format!(
                "process {} did not exit after TerminateProcess",
                req.pid
            ))
        }

        #[cfg(not(any(unix, windows)))]
        {
            Err("unsupported platform".to_owned())
        }
    }
}

fn wait_for_exit(pid: u32, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !is_pid_running(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(EXIT_POLL_INTERVAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct FakeProcessTable {
        alive: Mutex<Vec<ManagedProcessSnapshot>>,
    }

    impl ProcessTable for FakeProcessTable {
        fn inspect(&self, pid: u32) -> ManagedProcessInspection {
            self.alive
                .lock()
                .unwrap()
                .iter()
                .find(|s| s.pid == pid)
                .cloned()
                .map(ManagedProcessInspection::Alive)
                .unwrap_or(ManagedProcessInspection::NotFound)
        }
    }

    struct FakeTerminator {
        killed: Mutex<Vec<u32>>,
    }

    impl ProcessTerminator for FakeTerminator {
        fn terminate(&self, req: &TerminateRequest) -> Result<bool, String> {
            self.killed.lock().unwrap().push(req.pid);
            Ok(true)
        }
    }

    #[test]
    fn shutdown_helpers_terminates_helpers_preserves_terminal_workers_and_blocks_new_helpers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let table = Arc::new(FakeProcessTable {
            alive: Mutex::new(vec![
                ManagedProcessSnapshot {
                    pid: 1001,
                    command_line: Some("opencode serve --port 1234".to_owned()),
                    started_at: Some("t1".to_owned()),
                },
                ManagedProcessSnapshot {
                    pid: 2002,
                    command_line: Some("lyrel-terminal-worker --serve".to_owned()),
                    started_at: Some("t2".to_owned()),
                },
            ]),
        });
        let terminator = Arc::new(FakeTerminator {
            killed: Mutex::new(Vec::new()),
        });
        let ledger = ManagedProcessLedger::new(
            dir.path(),
            Arc::clone(&table) as Arc<dyn ProcessTable>,
            Arc::clone(&terminator) as Arc<dyn ProcessTerminator>,
        );

        let helper = ledger
            .register_helper(
                "opencode",
                "serve",
                1001,
                "opencode",
                &["serve".to_owned(), "--port".to_owned(), "1234".to_owned()],
            )
            .expect("register helper");
        let worker = ledger
            .record(ManagedProcessRecordInput {
                owner: ProcessOwner {
                    provider: "terminal".to_owned(),
                    kind: "worker".to_owned(),
                },
                kind: ManagedProcessKind::TerminalWorker,
                pid: 2002,
                command: "lyrel-terminal-worker".to_owned(),
                args: vec!["--serve".to_owned()],
            })
            .expect("register terminal worker");

        let res = ledger.shutdown_helpers();
        assert_eq!(res.checked, 1);
        assert_eq!(res.terminated, 1);
        assert_eq!(*terminator.killed.lock().unwrap(), vec![1001]);

        let remaining = ledger.list();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, worker.id);
        assert!(!remaining.iter().any(|r| r.id == helper.id));

        let err = ledger
            .register_helper("opencode", "serve", 3003, "opencode", &[])
            .expect_err("register_helper must fail after shutdown_helpers");
        assert!(matches!(err, LedgerError::ShuttingDown));
    }

    #[test]
    fn windows_quoted_command_line_matches_managed_helper_record() {
        let record = ManagedProcessRecord {
            id: "opencode-serve-1".to_owned(),
            owner: ProcessOwner {
                provider: "opencode".to_owned(),
                kind: "serve".to_owned(),
            },
            kind: ManagedProcessKind::ManagedHelper,
            pid: 4242,
            command: r"C:\Users\dlivx\scoop\persist\bun\bin\opencode.exe".to_owned(),
            args: vec![
                "serve".to_owned(),
                "--hostname".to_owned(),
                "127.0.0.1".to_owned(),
                "--port".to_owned(),
                "4096".to_owned(),
            ],
            in_daemon_kill_job: true,
            identity: ProcessIdentity {
                started_at: Some("2026-12-31T00:00:00Z".to_owned()),
                command_line: Some(
                    "opencode.exe serve --hostname 127.0.0.1 --port 4096".to_owned(),
                ),
            },
            created_at: "2026-12-31T00:00:00Z".to_owned(),
        };
        let snapshot = ManagedProcessSnapshot {
            pid: 4242,
            command_line: Some(
                r#""C:\Users\dlivx\scoop\persist\bun\bin\opencode.exe" serve --hostname 127.0.0.1 --port 4096"#.to_owned(),
            ),
            started_at: Some("2026-12-31T00:00:00Z".to_owned()),
        };
        assert!(process_identity_matches(&record, &snapshot));
    }

    #[cfg(windows)]
    #[test]
    fn inspect_windows_reads_current_process_command_line_via_ntdll() {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        let pid = std::process::id();
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        assert!(!handle.is_null(), "OpenProcess failed for current PID");
        let ntdll_cmd = query_windows_command_line_ntdll(handle);
        unsafe { CloseHandle(handle) };
        let direct_cmd =
            ntdll_cmd.expect("ntdll NtQueryInformationProcess must return command line directly");

        let inspection = SystemProcessTable.inspect(pid);
        let ManagedProcessInspection::Alive(snap) = inspection else {
            panic!("expected current process to inspect as Alive, got {inspection:?}");
        };
        assert_eq!(snap.pid, pid);
        assert!(
            snap.started_at
                .as_deref()
                .is_some_and(|s| s.starts_with("win-filetime:"))
        );
        let cmd = snap.command_line.expect("ntdll must return command line");
        assert_eq!(cmd, direct_cmd);
        let exe_name = std::env::current_exe()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            cmd.to_ascii_lowercase().contains(&exe_name),
            "expected '{cmd}' to contain '{exe_name}'"
        );
    }
}
