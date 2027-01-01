use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lyrel_daemon::atomic_fs::{
    ATOMIC_RETRY_BUDGET, ATOMIC_RETRY_STEP, AtomicFsError, FsOps, PlatformKind,
    create_private_file_if_missing, read_file_with_retry_with_ops, write_file_atomic,
    write_file_atomic_with_ops, write_json_atomic,
};
use lyrel_daemon::paths::{
    LINUX_MAX_UNIX_SOCKET_PATH_BYTES, MACOS_MAX_UNIX_SOCKET_PATH_BYTES, db_path, default_port,
    managed_processes_dir, pid_file_path, resolve_lyrel_home_from_env,
    resolve_unix_owner_socket_path, server_id_path,
};

#[test]
fn paths_default_to_lyrel_home_and_port_6789() {
    assert_eq!(default_port(), 6789);
    assert_ne!(default_port(), 6767);

    let resolved_default =
        resolve_lyrel_home_from_env(None, Some(Path::new("/users/alice"))).unwrap();
    assert_eq!(resolved_default, PathBuf::from("/users/alice/.lyrel"));
    assert!(!resolved_default.to_string_lossy().contains(".paseo"));

    let resolved_override =
        resolve_lyrel_home_from_env(Some(" /tmp/custom-lyrel "), Some(Path::new("/users/alice")))
            .unwrap();
    assert_eq!(resolved_override, PathBuf::from("/tmp/custom-lyrel"));

    assert_eq!(
        db_path(&resolved_override),
        PathBuf::from("/tmp/custom-lyrel/lyrel.db")
    );
    assert_eq!(
        pid_file_path(&resolved_override),
        PathBuf::from("/tmp/custom-lyrel/lyrel.pid")
    );
    assert_eq!(
        server_id_path(&resolved_override),
        PathBuf::from("/tmp/custom-lyrel/server-id")
    );
    assert_eq!(
        managed_processes_dir(&resolved_override),
        PathBuf::from("/tmp/custom-lyrel/runtime/managed-processes")
    );
}

#[test]
fn unix_owner_socket_path_enforces_macos_and_linux_budgets_with_tmp_fallback() {
    let long_xdg = "/".to_owned() + &"x".repeat(120);
    let mac = resolve_unix_owner_socket_path(
        Path::new("/home/alice/.lyrel"),
        Some(&long_xdg),
        Path::new("/var/tmp"),
        501,
        MACOS_MAX_UNIX_SOCKET_PATH_BYTES,
    )
    .unwrap();
    assert!(
        mac.socket_path
            .to_string_lossy()
            .starts_with("/tmp/lyrel-501/owner-")
    );
    assert!(mac.socket_path.to_string_lossy().len() <= MACOS_MAX_UNIX_SOCKET_PATH_BYTES);

    let short_xdg = "/run/user/1000";
    let linux = resolve_unix_owner_socket_path(
        Path::new("/home/alice/.lyrel"),
        Some(short_xdg),
        Path::new("/var/tmp"),
        1000,
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES,
    )
    .unwrap();
    assert!(linux.socket_path.to_string_lossy().len() <= LINUX_MAX_UNIX_SOCKET_PATH_BYTES);
    assert!(linux.socket_path.to_string_lossy().contains("owner-"));

    // Boundary check: path exceeding 103B on macOS falls back even if it would fit Linux 107B.
    let target_len = 105;
    // Build XDG dir so "<xdg>/lyrel/owner-<16hex>.sock" has exact length 105.
    let suffix_len = "/lyrel/owner-0123456789abcdef.sock".len();
    let mid_xdg = "/".to_owned() + &"d".repeat(target_len - suffix_len - 1);
    let mac_fallback = resolve_unix_owner_socket_path(
        Path::new("/home/alice/.lyrel"),
        Some(&mid_xdg),
        Path::new("/var/tmp"),
        501,
        MACOS_MAX_UNIX_SOCKET_PATH_BYTES,
    )
    .unwrap();
    assert!(
        mac_fallback
            .socket_path
            .to_string_lossy()
            .starts_with("/tmp/lyrel-501/")
    );

    let linux_fits = resolve_unix_owner_socket_path(
        Path::new("/home/alice/.lyrel"),
        Some(&mid_xdg),
        Path::new("/var/tmp"),
        501,
        LINUX_MAX_UNIX_SOCKET_PATH_BYTES,
    )
    .unwrap();
    assert!(
        linux_fits
            .socket_path
            .to_string_lossy()
            .starts_with(&mid_xdg)
    );
    assert_eq!(linux_fits.socket_path.to_string_lossy().len(), target_len);

    // Even fallback exceeding absurdly small budget fails cleanly.
    let err = resolve_unix_owner_socket_path(
        Path::new("/home/alice/.lyrel"),
        Some(&long_xdg),
        Path::new("/var/tmp"),
        501,
        20,
    )
    .unwrap_err();
    assert!(err.to_string().contains("budget"));
}

#[test]
fn write_and_json_atomic_replace_without_leftovers() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("state").join("config.json");

    write_file_atomic(&target, b"first").unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"first");

    let payload = serde_json::json!({ "ok": true, "count": 42 });
    write_json_atomic(&target, &payload).unwrap();
    let parsed: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
    assert_eq!(parsed, payload);

    let entries: Vec<_> = std::fs::read_dir(target.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["config.json".to_owned()]);

    let private_file = dir.path().join("empty.db");
    create_private_file_if_missing(&private_file).unwrap();
    assert!(private_file.exists());
    // Calling again must not truncate or fail.
    write_file_atomic(&private_file, b"keep-me").unwrap();
    create_private_file_if_missing(&private_file).unwrap();
    assert_eq!(std::fs::read(&private_file).unwrap(), b"keep-me");
}

struct MockRetryOps {
    platform: PlatformKind,
    elapsed_ms: Cell<u64>,
    sleeps_ms: RefCell<Vec<u64>>,
    rename_failures_remaining: Cell<usize>,
    read_failures_remaining: Cell<usize>,
    rename_err_kind: io::ErrorKind,
    rename_raw_os_error: Option<i32>,
    synced: Cell<bool>,
    cleaned_tmp: Cell<bool>,
}

impl FsOps for MockRetryOps {
    fn platform(&self) -> PlatformKind {
        self.platform
    }

    fn ensure_private_dir(&self, path: &Path) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn write_temp_and_sync(&self, temp_path: &Path, data: &[u8]) -> io::Result<()> {
        std::fs::write(temp_path, data)?;
        self.synced.set(true);
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        let left = self.rename_failures_remaining.get();
        if left > 0 {
            self.rename_failures_remaining.set(left - 1);
            if let Some(code) = self.rename_raw_os_error {
                return Err(io::Error::from_raw_os_error(code));
            }
            return Err(io::Error::new(self.rename_err_kind, "transient lock"));
        }
        std::fs::rename(from, to)
    }

    fn remove_file_if_exists(&self, path: &Path) -> io::Result<()> {
        self.cleaned_tmp.set(true);
        match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn read_file(&self, path: &Path) -> io::Result<Vec<u8>> {
        let left = self.read_failures_remaining.get();
        if left > 0 {
            self.read_failures_remaining.set(left - 1);
            return Err(io::Error::from_raw_os_error(32)); // ERROR_SHARING_VIOLATION
        }
        std::fs::read(path)
    }

    fn elapsed(&self) -> Duration {
        Duration::from_millis(self.elapsed_ms.get())
    }

    fn sleep(&self, duration: Duration) {
        let ms = duration.as_millis() as u64;
        self.sleeps_ms.borrow_mut().push(ms);
        self.elapsed_ms.set(self.elapsed_ms.get() + ms);
    }
}

#[test]
fn windows_atomic_write_and_read_retry_within_250ms_budget_in_10ms_steps() {
    assert_eq!(ATOMIC_RETRY_BUDGET, Duration::from_millis(250));
    assert_eq!(ATOMIC_RETRY_STEP, Duration::from_millis(10));

    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("state.json");

    // Transient PermissionDenied / EACCES clears after 3 retries (30ms).
    let ops = MockRetryOps {
        platform: PlatformKind::Windows,
        elapsed_ms: Cell::new(0),
        sleeps_ms: RefCell::new(Vec::new()),
        rename_failures_remaining: Cell::new(3),
        read_failures_remaining: Cell::new(2),
        rename_err_kind: io::ErrorKind::PermissionDenied,
        rename_raw_os_error: None,
        synced: Cell::new(false),
        cleaned_tmp: Cell::new(false),
    };
    write_file_atomic_with_ops(&target, b"retried", &ops).unwrap();
    assert!(ops.synced.get());
    assert_eq!(*ops.sleeps_ms.borrow(), vec![10, 10, 10]);
    assert_eq!(std::fs::read(&target).unwrap(), b"retried");

    ops.sleeps_ms.borrow_mut().clear();
    ops.elapsed_ms.set(0);
    let data = read_file_with_retry_with_ops(&target, &ops).unwrap();
    assert_eq!(data, b"retried");
    assert_eq!(*ops.sleeps_ms.borrow(), vec![10, 10]);

    // Exhausting the 250ms budget fails and cleans up temp file.
    let failing_ops = MockRetryOps {
        platform: PlatformKind::Windows,
        elapsed_ms: Cell::new(0),
        sleeps_ms: RefCell::new(Vec::new()),
        rename_failures_remaining: Cell::new(100),
        read_failures_remaining: Cell::new(0),
        rename_err_kind: io::ErrorKind::Other,
        rename_raw_os_error: Some(32), // ERROR_SHARING_VIOLATION (EBUSY-equivalent)
        synced: Cell::new(false),
        cleaned_tmp: Cell::new(false),
    };
    let err = write_file_atomic_with_ops(&target, b"never", &failing_ops).unwrap_err();
    assert!(matches!(err, AtomicFsError::Io(_)));
    assert!(failing_ops.cleaned_tmp.get());
    assert_eq!(failing_ops.elapsed_ms.get(), 250);
    assert!(failing_ops.sleeps_ms.borrow().iter().all(|&s| s == 10));

    // POSIX must not retry PermissionDenied.
    let posix_ops = MockRetryOps {
        platform: PlatformKind::Posix,
        elapsed_ms: Cell::new(0),
        sleeps_ms: RefCell::new(Vec::new()),
        rename_failures_remaining: Cell::new(1),
        read_failures_remaining: Cell::new(0),
        rename_err_kind: io::ErrorKind::PermissionDenied,
        rename_raw_os_error: None,
        synced: Cell::new(false),
        cleaned_tmp: Cell::new(false),
    };
    assert!(write_file_atomic_with_ops(&target, b"nope", &posix_ops).is_err());
    assert!(posix_ops.sleeps_ms.borrow().is_empty());
    assert!(posix_ops.cleaned_tmp.get());
}
