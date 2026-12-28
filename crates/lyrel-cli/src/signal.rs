//! Lightweight SIGINT handling returning exit code `130`.

use std::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` once a SIGINT / Ctrl+C signal has been observed.
pub fn is_interrupted() -> bool {
    INTERRUPTED.load(Ordering::Acquire)
}

/// Resets the interruption flag (useful in tests or fresh runs).
pub fn reset_interrupted() {
    INTERRUPTED.store(false, Ordering::Release);
}

/// Installs a best-effort process-wide SIGINT / Ctrl+C handler.
pub fn install_sigint_handler() {
    #[cfg(unix)]
    {
        extern "C" fn handle_sigint(_sig: libc::c_int) {
            INTERRUPTED.store(true, Ordering::Release);
        }
        // SAFETY: Setting an atomic flag inside a signal handler is async-signal-safe.
        unsafe {
            libc::signal(libc::SIGINT, handle_sigint as *const () as usize);
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{CTRL_C_EVENT, SetConsoleCtrlHandler};
        unsafe extern "system" fn handle_ctrl(ctrl_type: u32) -> i32 {
            if ctrl_type == CTRL_C_EVENT {
                INTERRUPTED.store(true, Ordering::Release);
                return 1;
            }
            0
        }
        // SAFETY: Handler only stores to an AtomicBool and returns immediately.
        unsafe {
            SetConsoleCtrlHandler(Some(handle_ctrl), 1);
        }
    }
}
