//! Reference-counted screen/system keep-awake controller for dictation and voice sessions.
//!
//! Uses `SetThreadExecutionState` on Windows when the active reference count transitions
//! between `0` and `1`. On `wasm32` and platforms without a wired power API, the virtual
//! reference count still tracks active leases safely as a no-op backend.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};

use nsh_core::prelude::*;

/// Platform backend hook toggled strictly on `0 -> 1` and `1 -> 0` lease transitions.
pub trait KeepAwakeBackend: Send + Sync {
    /// Activates the platform keep-awake assertion.
    fn enable(&self);

    /// Clears the platform keep-awake assertion.
    fn disable(&self);
}

#[cfg(target_os = "windows")]
enum PowerCommand {
    Enable,
    Disable,
}

#[cfg(target_os = "windows")]
struct WindowsKeepAwakeBackend {
    tx: Mutex<Option<std::sync::mpsc::Sender<PowerCommand>>>,
}

#[cfg(target_os = "windows")]
impl WindowsKeepAwakeBackend {
    fn new() -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<PowerCommand>();
        let spawn_result = std::thread::Builder::new()
            .name("lyrel-keep-awake".to_owned())
            .spawn(move || {
                use windows::Win32::System::Power::{
                    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
                };

                while let Ok(cmd) = rx.recv() {
                    let flags = match cmd {
                        PowerCommand::Enable => {
                            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
                        }
                        PowerCommand::Disable => ES_CONTINUOUS,
                    };
                    // SAFETY: `SetThreadExecutionState` accepts a plain bitflag value with no
                    // pointer/aliasing requirements, and running every command on this single
                    // dedicated OS thread guarantees acquire/release share thread affinity.
                    unsafe {
                        let _ = SetThreadExecutionState(flags);
                    }
                }
                // SAFETY: Ensure any lingering execution state assertion is cleared when the
                // worker channel closes.
                unsafe {
                    let _ = SetThreadExecutionState(ES_CONTINUOUS);
                }
            });

        let sender = spawn_result.ok().map(|_| tx);
        Self {
            tx: Mutex::new(sender),
        }
    }

    fn send(&self, cmd: PowerCommand) {
        let guard = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref tx) = *guard {
            let _ = tx.send(cmd);
        }
    }
}

#[cfg(target_os = "windows")]
impl KeepAwakeBackend for WindowsKeepAwakeBackend {
    fn enable(&self) {
        self.send(PowerCommand::Enable);
    }

    fn disable(&self) {
        self.send(PowerCommand::Disable);
    }
}

#[cfg(not(target_os = "windows"))]
struct NoopKeepAwakeBackend;

#[cfg(not(target_os = "windows"))]
impl KeepAwakeBackend for NoopKeepAwakeBackend {
    fn enable(&self) {}
    fn disable(&self) {}
}

#[derive(Default)]
struct LeaseState {
    next_token: u64,
    leases: BTreeMap<u64, String>,
}

/// Reference-counted keep-awake coordinator backed by an injectable [`KeepAwakeBackend`].
///
/// The backend is enabled once when the active lease count transitions `0 -> 1` and
/// disabled once when it returns `1 -> 0`.
pub struct KeepAwakeController {
    backend: Arc<dyn KeepAwakeBackend>,
    state: Mutex<LeaseState>,
}

impl KeepAwakeController {
    /// Creates a new controller using the provided platform backend.
    pub fn new(backend: Arc<dyn KeepAwakeBackend>) -> Self {
        Self {
            backend,
            state: Mutex::new(LeaseState {
                next_token: 1,
                leases: BTreeMap::new(),
            }),
        }
    }

    /// Acquires a new keep-awake lease for `reason` and returns its unique non-zero token.
    pub fn acquire(&self, reason: Option<&str>) -> u64 {
        let label = reason
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("voice-session")
            .to_owned();

        let (token, should_enable) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let token = guard.next_token.max(1);
            guard.next_token = token.saturating_add(1).max(1);
            let was_empty = guard.leases.is_empty();
            guard.leases.insert(token, label);
            (token, was_empty)
        };

        if should_enable {
            self.backend.enable();
        }
        token
    }

    /// Releases a previously acquired lease token. Returns `true` if it was active.
    pub fn release(&self, token: u64) -> bool {
        let (removed, should_disable) = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let removed = guard.leases.remove(&token).is_some();
            (removed, removed && guard.leases.is_empty())
        };

        if should_disable {
            self.backend.disable();
        }
        removed
    }

    /// Releases all active leases and disables the backend if any were held.
    pub fn release_all(&self) -> u32 {
        let count = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            let count = guard.leases.len() as u32;
            guard.leases.clear();
            count
        };

        if count > 0 {
            self.backend.disable();
        }
        count
    }

    /// Returns the number of currently active keep-awake leases.
    pub fn active_count(&self) -> u32 {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.leases.len() as u32
    }

    /// Returns whether at least one keep-awake lease is active.
    pub fn is_active(&self) -> bool {
        self.active_count() > 0
    }

    /// Returns the active lease reasons in token order.
    pub fn active_reasons(&self) -> Vec<String> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.leases.values().cloned().collect()
    }
}

impl Drop for KeepAwakeController {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

fn default_backend() -> Arc<dyn KeepAwakeBackend> {
    #[cfg(target_os = "windows")]
    {
        Arc::new(WindowsKeepAwakeBackend::new())
    }
    #[cfg(not(target_os = "windows"))]
    {
        Arc::new(NoopKeepAwakeBackend)
    }
}

pub(crate) fn shared_keep_awake() -> &'static KeepAwakeController {
    static CONTROLLER: OnceLock<KeepAwakeController> = OnceLock::new();
    CONTROLLER.get_or_init(|| KeepAwakeController::new(default_backend()))
}

/// Reference-counted screen/system keep-awake service exposed to TSX as `KeepAwake`.
#[module]
pub struct KeepAwake;

#[module]
impl KeepAwake {
    /// Acquires a keep-awake lease for the optional `reason` and returns a unique token.
    pub fn acquire(reason: Option<String>) -> u64 {
        shared_keep_awake().acquire(reason.as_deref())
    }

    /// Releases a previously acquired keep-awake lease token.
    ///
    /// Returns `true` when the token was active and released, `false` if already released or unknown.
    pub fn release(token: u64) -> bool {
        shared_keep_awake().release(token)
    }

    /// Releases all active keep-awake leases and returns how many were cleared.
    pub fn release_all() -> u32 {
        shared_keep_awake().release_all()
    }

    /// Number of currently active keep-awake leases.
    pub fn active_count() -> u32 {
        shared_keep_awake().active_count()
    }

    /// Whether any keep-awake lease is currently active.
    pub fn is_active() -> bool {
        shared_keep_awake().is_active()
    }

    /// Active lease reason labels in acquisition order.
    pub fn active_reasons() -> Vec<String> {
        shared_keep_awake().active_reasons()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[derive(Default)]
    struct RecordingBackend {
        enables: AtomicU32,
        disables: AtomicU32,
    }

    impl KeepAwakeBackend for RecordingBackend {
        fn enable(&self) {
            self.enables.fetch_add(1, Ordering::SeqCst);
        }

        fn disable(&self) {
            self.disables.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn refcounts_enable_on_first_acquire_and_disable_on_last_release() {
        let backend = Arc::new(RecordingBackend::default());
        let controller = KeepAwakeController::new(backend.clone());

        assert!(!controller.is_active());
        assert_eq!(controller.active_count(), 0);

        let t1 = controller.acquire(Some("dictation"));
        assert!(t1 > 0);
        assert!(controller.is_active());
        assert_eq!(controller.active_count(), 1);
        assert_eq!(backend.enables.load(Ordering::SeqCst), 1);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 0);

        let t2 = controller.acquire(Some("realtime-voice"));
        assert_ne!(t1, t2);
        assert_eq!(controller.active_count(), 2);
        // Second acquire must NOT double-enable the OS backend.
        assert_eq!(backend.enables.load(Ordering::SeqCst), 1);
        assert_eq!(
            controller.active_reasons(),
            vec!["dictation".to_owned(), "realtime-voice".to_owned()]
        );

        // Releasing first token keeps backend active.
        assert!(controller.release(t1));
        assert!(controller.is_active());
        assert_eq!(controller.active_count(), 1);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 0);

        // Double-releasing t1 is idempotent and returns false.
        assert!(!controller.release(t1));
        assert_eq!(controller.active_count(), 1);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 0);

        // Releasing last token disables backend once.
        assert!(controller.release(t2));
        assert!(!controller.is_active());
        assert_eq!(controller.active_count(), 0);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 1);

        // Re-acquiring after returning to zero re-enables cleanly.
        let t3 = controller.acquire(None);
        assert_eq!(
            controller.active_reasons(),
            vec!["voice-session".to_owned()]
        );
        assert_eq!(backend.enables.load(Ordering::SeqCst), 2);
        assert_eq!(controller.release_all(), 1);
        assert_eq!(backend.disables.load(Ordering::SeqCst), 2);
        assert!(!controller.release(t3));
    }

    #[test]
    fn release_all_on_empty_does_not_call_disable_and_drop_releases_active() {
        let backend = Arc::new(RecordingBackend::default());
        {
            let controller = KeepAwakeController::new(backend.clone());
            assert_eq!(controller.release_all(), 0);
            assert_eq!(backend.disables.load(Ordering::SeqCst), 0);

            let _t1 = controller.acquire(Some("call-a"));
            let _t2 = controller.acquire(Some("call-b"));
            assert_eq!(backend.enables.load(Ordering::SeqCst), 1);
        }
        // Drop must release all remaining leases and call disable once.
        assert_eq!(backend.disables.load(Ordering::SeqCst), 1);
    }
}
