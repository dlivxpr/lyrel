//! Supervisor PID lock (`lyrel.pid`), 30s mtime heartbeat, and boot-aware stale-lock takeover.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::atomic_fs::{ensure_private_dir, read_file_with_retry, write_json_atomic};
use crate::paths::pid_file_path;

/// Interval between `lyrel.pid` mtime heartbeat touches (`30s`).
pub const PID_LOCK_HEARTBEAT_INTERVAL_MS: u64 = 30_000;

/// Tolerance when comparing stamped `startedAt` against derived wall-clock boot instant (`5s`).
pub const BOOT_INSTANT_TOLERANCE_MS: i64 = 5_000;

const PID_LOCK_READ_RETRY_ATTEMPTS: usize = 10;
const PID_LOCK_READ_RETRY_DELAY_MS: u64 = 50;

/// Persisted lock descriptor stored at `$LYREL_HOME/lyrel.pid`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PidLockInfo {
    /// Owning supervisor process ID.
    pub pid: u32,
    /// ISO-8601 UTC timestamp when the supervisor acquired the lock.
    pub started_at: String,
    /// Hostname reported by the operating system.
    pub hostname: String,
    /// Owning user ID (`0` on Windows where POSIX uid is unavailable).
    pub uid: u32,
    /// Public TCP/WS listen address once ready, or `null` while booting.
    pub listen: Option<String>,
    /// Private local owner IPC endpoint (UDS path or Windows Named Pipe).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_endpoint: Option<String>,
    /// Stable daemon `server-id` once initialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    /// Whether this daemon instance is managed by the desktop application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_managed: Option<bool>,
    /// Indicates active mtime heartbeat updates (`true`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat: Option<bool>,
    /// Platform boot identifier (Linux `/proc/sys/kernel/random/boot_id` when available).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// Daemon package version that created this lock file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Errors raised during `lyrel.pid` lock acquisition, refresh, or release.
#[derive(Debug, Error)]
pub enum PidLockError {
    /// A live supervisor already owns `lyrel.pid`.
    #[error("Another Lyrel daemon is already running (PID {pid}, started {started_at})")]
    AlreadyRunning {
        /// Running supervisor PID.
        pid: u32,
        /// Running supervisor start timestamp.
        started_at: String,
        /// Existing lock record.
        existing: Box<PidLockInfo>,
    },
    /// Lock file disappeared or belongs to a different PID during refresh/update.
    #[error("PID lock conflict: {0}")]
    Conflict(String),
    /// Lock file exists but remained unreadable/corrupt after retries.
    #[error("Cannot read daemon state at {path}: {detail}")]
    StateReadFailed {
        /// Path to `lyrel.pid`.
        path: String,
        /// Underlying failure summary.
        detail: String,
    },
    /// Underlying filesystem error.
    #[error("PID lock filesystem error: {0}")]
    Io(#[from] io::Error),
    /// Atomic persistence error.
    #[error("PID lock atomic write error: {0}")]
    Atomic(#[from] crate::atomic_fs::AtomicFsError),
}

/// Guard stopping the background `lyrel.pid` heartbeat thread on drop.
pub struct HeartbeatGuard {
    stopping: Arc<AtomicBool>,
    cv: Arc<Condvar>,
    join: Option<JoinHandle<()>>,
}

impl HeartbeatGuard {
    /// Stops the heartbeat thread cleanly and joins it.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stopping.store(true, Ordering::Release);
        self.cv.notify_all();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HeartbeatGuard {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// Returns the platform boot identifier on Linux, or `None` elsewhere.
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

/// Returns the current system uptime in milliseconds, when supported.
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
        // SAFETY: `ts` is a valid initialized `timespec` output pointer.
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

/// Determines whether a stamped process record was created during the current OS boot.
///
/// Prefers exact `bootId` comparison when both sides report one; otherwise falls back to
/// wall-clock boot instant with [`BOOT_INSTANT_TOLERANCE_MS`] (`5_000ms`).
pub fn written_during_this_boot(
    started_at: &str,
    stamp_boot_id: Option<&str>,
    now_ms: i64,
    uptime_ms: u64,
    this_boot_id: Option<&str>,
) -> bool {
    if let (Some(stamp_id), Some(current_id)) = (stamp_boot_id, this_boot_id)
        && !stamp_id.is_empty()
        && !current_id.is_empty()
    {
        return stamp_id == current_id;
    }
    let Ok(parsed) = DateTime::parse_from_rfc3339(started_at) else {
        return false;
    };
    let stamped_ms = parsed.timestamp_millis();
    let boot_instant_ms = now_ms.saturating_sub(uptime_ms as i64);
    stamped_ms >= boot_instant_ms.saturating_sub(BOOT_INSTANT_TOLERANCE_MS)
}

/// Checks whether a process with `pid` currently exists.
pub fn is_pid_running(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        // SAFETY: Signal `0` probes process existence without delivering a signal.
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
        // SAFETY: Queries existence/exit code of `pid` with minimal access rights.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            // ERROR_ACCESS_DENIED (5) implies the process exists under another principal.
            return io::Error::last_os_error().raw_os_error() == Some(5);
        }
        let mut exit_code: u32 = 0;
        let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
        unsafe {
            CloseHandle(handle);
        }
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Returns whether the supervisor described by `lock` is still alive during this OS boot.
pub fn is_lock_owner_running(lock: &PidLockInfo) -> bool {
    let now_ms = Utc::now().timestamp_millis();
    let this_boot_id = current_boot_id();
    let during_boot = match system_uptime_ms() {
        Some(uptime_ms) => written_during_this_boot(
            &lock.started_at,
            lock.boot_id.as_deref(),
            now_ms,
            uptime_ms,
            this_boot_id.as_deref(),
        ),
        None => match (lock.boot_id.as_deref(), this_boot_id.as_deref()) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        },
    };
    during_boot && is_pid_running(lock.pid)
}

/// Returns whether two lock records identify the exact same supervisor instance.
pub fn is_same_pid_lock(left: &PidLockInfo, right: &PidLockInfo) -> bool {
    left.pid == right.pid && left.started_at == right.started_at
}

/// Reads and validates `$LYREL_HOME/lyrel.pid` with bounded retries for transient partial writes.
pub fn read_pid_lock(home: &Path) -> Result<Option<PidLockInfo>, PidLockError> {
    let path = pid_file_path(home);
    let mut last_detail = String::new();
    let mut saw_empty = false;

    for attempt in 0..PID_LOCK_READ_RETRY_ATTEMPTS {
        match read_file_with_retry(&path) {
            Ok(bytes) => {
                if bytes.is_empty() {
                    saw_empty = true;
                } else {
                    saw_empty = false;
                    match serde_json::from_slice::<PidLockInfo>(&bytes) {
                        Ok(info) if info.pid > 0 => return Ok(Some(info)),
                        Ok(_) => last_detail = "lock pid must be positive".to_owned(),
                        Err(err) => last_detail = err.to_string(),
                    }
                }
            }
            Err(crate::atomic_fs::AtomicFsError::Io(err))
                if err.kind() == io::ErrorKind::NotFound =>
            {
                return Ok(None);
            }
            Err(err) => {
                saw_empty = false;
                last_detail = err.to_string();
            }
        }
        if attempt + 1 < PID_LOCK_READ_RETRY_ATTEMPTS {
            thread::sleep(Duration::from_millis(PID_LOCK_READ_RETRY_DELAY_MS));
        }
    }

    if saw_empty {
        return Ok(None);
    }
    Err(PidLockError::StateReadFailed {
        path: path.display().to_string(),
        detail: last_detail,
    })
}

/// Acquires `$LYREL_HOME/lyrel.pid`, safely taking over stale locks from dead or pre-boot owners.
pub fn acquire_pid_lock(
    home: &Path,
    owner_pid: Option<u32>,
    desktop_managed: bool,
) -> Result<PidLockInfo, PidLockError> {
    ensure_private_dir(home)?;
    let path = pid_file_path(home);
    let pid = owner_pid
        .filter(|&p| p > 0)
        .unwrap_or_else(std::process::id);

    if let Some(existing) = read_pid_lock(home)? {
        let alive = is_lock_owner_running(&existing);
        if existing.pid == pid && alive {
            let _ = refresh_pid_lock(home, pid);
            return Ok(existing);
        }
        if alive {
            return Err(PidLockError::AlreadyRunning {
                pid: existing.pid,
                started_at: existing.started_at.clone(),
                existing: Box::new(existing),
            });
        }
        // Confirm the lock did not change while checking staleness before unlinking.
        let confirmed = read_pid_lock(home)?;
        match confirmed {
            Some(ref current)
                if is_same_pid_lock(&existing, current) && !is_lock_owner_running(current) =>
            {
                let _ = fs::remove_file(&path);
            }
            Some(_) => {
                return Err(PidLockError::Conflict(
                    "PID lock changed while checking whether it was abandoned".to_owned(),
                ));
            }
            None => {}
        }
    } else if path.exists()
        && let Ok(meta) = fs::metadata(&path)
        && meta.len() == 0
    {
        let _ = fs::remove_file(&path);
    }

    let info = PidLockInfo {
        pid,
        started_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        hostname: current_hostname(),
        uid: current_uid(),
        listen: None,
        owner_endpoint: None,
        server_id: None,
        desktop_managed: Some(desktop_managed),
        heartbeat: Some(true),
        boot_id: current_boot_id(),
        version: Some(env!("CARGO_PKG_VERSION").to_owned()),
    };

    write_json_atomic(&path, &info)?;
    Ok(info)
}

/// Updates `listen`, `serverId`, and `ownerEndpoint` on the lock held by `owner_pid`.
pub fn update_pid_lock(
    home: &Path,
    owner_pid: u32,
    listen: Option<&str>,
    server_id: Option<&str>,
    owner_endpoint: Option<&str>,
) -> Result<PidLockInfo, PidLockError> {
    let mut existing = read_pid_lock(home)?.ok_or_else(|| {
        PidLockError::Conflict("Cannot update PID lock: lock file is missing".to_owned())
    })?;
    if existing.pid != owner_pid {
        return Err(PidLockError::Conflict(format!(
            "Cannot update PID lock owned by PID {}",
            existing.pid
        )));
    }
    existing.listen = listen.map(str::to_owned);
    existing.server_id = server_id.map(str::to_owned);
    existing.owner_endpoint = if listen.is_some() {
        owner_endpoint.map(str::to_owned)
    } else {
        None
    };
    write_json_atomic(&pid_file_path(home), &existing)?;
    Ok(existing)
}

/// Touches `$LYREL_HOME/lyrel.pid`'s mtime heartbeat after verifying ownership.
pub fn refresh_pid_lock(home: &Path, owner_pid: u32) -> Result<(), PidLockError> {
    let existing = read_pid_lock(home)?.ok_or_else(|| {
        PidLockError::Conflict("Cannot refresh PID lock: lock file is missing".to_owned())
    })?;
    if existing.pid != owner_pid {
        return Err(PidLockError::Conflict(format!(
            "Cannot refresh PID lock owned by PID {}",
            existing.pid
        )));
    }
    let file = OpenOptions::new().write(true).open(pid_file_path(home))?;
    file.set_modified(SystemTime::now())?;
    Ok(())
}

/// Releases `$LYREL_HOME/lyrel.pid` only if it is still owned by `owner_pid` (and `started_at` when given).
pub fn release_pid_lock(
    home: &Path,
    owner_pid: u32,
    started_at: Option<&str>,
) -> Result<(), PidLockError> {
    let path = pid_file_path(home);
    let Some(existing) = read_pid_lock(home)? else {
        return Ok(());
    };
    if existing.pid == owner_pid && started_at.is_none_or(|s| existing.started_at == s) {
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(PidLockError::Io(err)),
        }
    }
    Ok(())
}

/// Starts a background heartbeat thread that refreshes `lyrel.pid` mtime every `interval`.
pub fn start_pid_lock_heartbeat(home: &Path, owner_pid: u32, interval: Duration) -> HeartbeatGuard {
    let stopping = Arc::new(AtomicBool::new(false));
    let cv = Arc::new(Condvar::new());
    let lock = Arc::new(Mutex::new(()));

    let s = Arc::clone(&stopping);
    let c = Arc::clone(&cv);
    let l = Arc::clone(&lock);
    let home_owned = home.to_path_buf();

    let join = thread::Builder::new()
        .name("lyrel-pid-heartbeat".to_owned())
        .spawn(move || {
            while !s.load(Ordering::Acquire) {
                let guard = l.lock().unwrap_or_else(|e| e.into_inner());
                let _ = c.wait_timeout(guard, interval);
                if s.load(Ordering::Acquire) {
                    break;
                }
                let _ = refresh_pid_lock(&home_owned, owner_pid);
            }
        })
        .expect("spawn lyrel-pid-heartbeat thread");

    HeartbeatGuard {
        stopping,
        cv,
        join: Some(join),
    }
}

fn current_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "localhost".to_owned())
}

fn current_uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: `geteuid` always succeeds.
        unsafe { libc::geteuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}
