//! EOF、进程终止与 Windows 输出排空共享同一单次退出报告。

use super::super::{DaemonMsg, notify};
use super::*;
/// How long the death path will chase a child's exit status before giving up
/// and reporting `Exited { code: None }`. The pty hits EOF when the last slave
/// fd closes, which can land a few milliseconds ahead of the child becoming
/// reapable — that race is all this window exists to cover. Everything past it
/// is a pane that looks frozen to every attached client, so it stays short.
const EXIT_CODE_PROBE_WINDOW: Duration = Duration::from_millis(500);

const EXIT_CODE_PROBE_INTERVAL: Duration = Duration::from_millis(10);
pub(in crate::daemon::pane) struct DeathReporter {
    reported: AtomicBool,
    on_dead: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    exit_code: Mutex<Option<Box<dyn FnMut() -> Option<i32> + Send>>>,
}

impl DeathReporter {
    pub(in crate::daemon::pane) fn new(on_dead: impl FnOnce() + Send + 'static) -> Self {
        Self {
            reported: AtomicBool::new(false),
            on_dead: Mutex::new(Some(Box::new(on_dead))),
            exit_code: Mutex::new(None),
        }
    }

    pub(in crate::daemon::pane) fn probe_exit_code(
        &self,
        probe: impl FnMut() -> Option<i32> + Send + 'static,
    ) {
        *self.exit_code.lock().unwrap() = Some(Box::new(probe));
    }

    pub(super) fn probe_child(&self, child: Arc<Mutex<Box<dyn Child + Send + Sync>>>) {
        *self.exit_code.lock().unwrap() = Some(Box::new(move || {
            let deadline = std::time::Instant::now() + EXIT_CODE_PROBE_WINDOW;
            loop {
                // Drop may hold this mutex across wait(); never park EOF behind it.
                if let Ok(mut child) = child.try_lock() {
                    match child.try_wait() {
                        Ok(Some(status)) => return Some(status.exit_code() as i32),
                        Ok(None) => {}
                        Err(_) => return None,
                    }
                }
                if std::time::Instant::now() >= deadline {
                    return None;
                }
                std::thread::sleep(EXIT_CODE_PROBE_INTERVAL);
            }
        }));
    }

    #[cfg(windows)]
    fn has_reported(&self) -> bool {
        self.reported.load(Ordering::SeqCst)
    }

    pub(in crate::daemon::pane) fn report(
        &self,
        state: &Mutex<PaneState>,
        shutting_down: &AtomicBool,
    ) {
        if self.reported.swap(true, Ordering::SeqCst) {
            return;
        }
        let code = self
            .exit_code
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|probe| probe());
        let mut st = state.lock().unwrap();
        st.alive = false;
        st.exit_code = code;
        let PaneState {
            subscriptions,
            graphics,
            program,
            ..
        } = &mut *st;
        subscriptions.release_graphics(graphics);
        // A shell that is gone has no live prompt to clear later: drop the
        // transient idle/working/blocked records now, while the attached
        // consumer can still receive the ordered delta before `Exited`.
        if let Some(delta) = program.exited() {
            subscriptions.publish_program_status(
                crate::core::program_status::ProgramStatusFrame::Update(delta),
                graphics,
            );
        }
        let pane = st.id;
        log::info!(
            "pane {pane} exited; exit_code={code:?} shutdown_requested={}",
            shutting_down.load(Ordering::SeqCst)
        );
        if shutting_down.load(Ordering::SeqCst) {
            drop(st);
            crate::core::machine::observe_pane(pane, |p| p.live = false);
            return;
        }
        let subscribed = st.subscriptions.controller_epoch().is_some();
        notify(&mut st, DaemonMsg::Exited { code });
        drop(st);
        crate::core::machine::observe_pane(pane, |p| p.live = false);
        if subscribed {
            return;
        }
        if let Some(on_dead) = self.on_dead.lock().unwrap().take() {
            on_dead();
        }
    }
}

/// Releases the PTY master without holding its slot mutex during destruction.
///
/// `ClosePseudoConsole` may wait while the output pipe is drained, and the same
/// slot is what `resize` locks. Dropping the master only after releasing the
/// mutex keeps a concurrent resize from parking behind a close that is itself
/// waiting on the reader.
#[cfg(windows)]
pub(super) fn close_pty_master(master: &Mutex<Option<Box<dyn MasterPty + Send>>>) {
    let owned = master.lock().ok().and_then(|mut slot| slot.take());
    drop(owned);
}

/// How long the Windows exit monitor lets the reader announce the death on its
/// own before doing it itself.
///
/// The reader is the better reporter: it publishes `Exited` only after it has
/// forwarded every byte that preceded EOF, which is what keeps a short-lived
/// command's final frame ahead of its exit. But EOF is not guaranteed. A
/// grandchild that inherited the ConPTY output pipe holds it open after the
/// shell is gone — `cmd /c start …` is enough — and `ClosePseudoConsole` then
/// never completes. Without this window such a pane would read as alive
/// forever to every attached client.
#[cfg(windows)]
const EXIT_DRAIN_WINDOW: Duration = Duration::from_secs(2);

#[cfg(windows)]
const EXIT_DRAIN_POLL: Duration = Duration::from_millis(10);

/// Releases the pseudoconsole, then reports the pane's death — preferring the
/// reader's EOF-ordered report and falling back to its own after `window`.
///
/// Must run on a background thread: both halves block.
#[cfg(windows)]
fn drain_then_report(
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    state: Arc<Mutex<PaneState>>,
    shutting_down: Arc<AtomicBool>,
    death: Arc<DeathReporter>,
    window: Duration,
) {
    // `ClosePseudoConsole` can block until the reader drains the pipe, so it
    // cannot run on the thread that owns the deadline below.
    std::thread::Builder::new()
        .name("lyrel-daemon-pane-pty-close".to_string())
        .spawn(move || close_pty_master(&master))
        .expect("spawn daemon pane pty close thread");

    let deadline = std::time::Instant::now() + window;
    while !death.has_reported() && std::time::Instant::now() < deadline {
        std::thread::sleep(EXIT_DRAIN_POLL);
    }
    // `DeathReporter` is idempotent, so this is a no-op whenever the reader
    // already got there — which is the ordinary case.
    death.report(&state, &shutting_down);
}
#[cfg(windows)]
pub(super) fn spawn_exit_monitor(
    shell_pid: Option<u32>,
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    state: Arc<Mutex<PaneState>>,
    shutting_down: Arc<AtomicBool>,
    death: Arc<DeathReporter>,
) {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::Threading::{
        INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, RegisterWaitForSingleObject, UnregisterWaitEx,
        WT_EXECUTELONGFUNCTION, WT_EXECUTEONLYONCE, WaitForSingleObject,
    };

    struct ExitWaitContext {
        process_handle: isize,
        wait_handle: Mutex<isize>,
        master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
        state: Arc<Mutex<PaneState>>,
        shutting_down: Arc<AtomicBool>,
        death: Arc<DeathReporter>,
    }

    unsafe extern "system" fn on_process_exit(param: *mut c_void, _timed_out: bool) {
        let ctx = unsafe { Box::from_raw(param as *mut ExitWaitContext) };
        let wait_handle = *ctx.wait_handle.lock().unwrap();
        if wait_handle != 0 {
            unsafe {
                UnregisterWaitEx(wait_handle as HANDLE, std::ptr::null_mut());
            }
        }
        unsafe {
            CloseHandle(ctx.process_handle as HANDLE);
        }
        drain_then_report(
            ctx.master,
            ctx.state,
            ctx.shutting_down,
            ctx.death,
            EXIT_DRAIN_WINDOW,
        );
    }

    let Some(pid) = shell_pid else { return };
    let handle = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        // The process may have exited before OpenProcess ran, so go
        // straight to the close-and-report path — off this thread, since
        // pane construction is what calls us.
        std::thread::Builder::new()
            .name("lyrel-daemon-pane-exit-fallback".to_string())
            .spawn(move || {
                drain_then_report(master, state, shutting_down, death, EXIT_DRAIN_WINDOW);
            })
            .expect("spawn daemon pane exit fallback thread");
        return;
    }

    let ctx = Box::new(ExitWaitContext {
        process_handle: handle as isize,
        wait_handle: Mutex::new(0),
        master: master.clone(),
        state: state.clone(),
        shutting_down: shutting_down.clone(),
        death: death.clone(),
    });
    let ctx_ptr = Box::into_raw(ctx);
    let mut wait_handle: HANDLE = std::ptr::null_mut();
    // Hold the wait_handle mutex across RegisterWaitForSingleObject so an
    // immediate callback on another thread observes the populated wait_handle.
    let registered = unsafe {
        let mut guard = (*ctx_ptr).wait_handle.lock().unwrap();
        let ok = RegisterWaitForSingleObject(
            &mut wait_handle,
            handle,
            Some(on_process_exit),
            ctx_ptr.cast(),
            INFINITE,
            WT_EXECUTEONLYONCE | WT_EXECUTELONGFUNCTION,
        ) != 0;
        if ok {
            *guard = wait_handle as isize;
        }
        ok
    };
    if registered {
        return;
    }

    // Fallback if thread-pool registration fails: drop the leaked context and
    // watch on a dedicated thread as before.
    let ctx = unsafe { Box::from_raw(ctx_ptr) };
    let handle = ctx.process_handle;
    std::thread::Builder::new()
        .name("lyrel-daemon-pane-exit-monitor".to_string())
        .spawn(move || {
            let handle = handle as HANDLE;
            unsafe {
                WaitForSingleObject(handle, INFINITE);
                CloseHandle(handle);
            }
            drain_then_report(
                ctx.master,
                ctx.state,
                ctx.shutting_down,
                ctx.death,
                EXIT_DRAIN_WINDOW,
            );
        })
        .expect("spawn daemon pane exit monitor thread");
}

#[cfg(test)]
mod tests;
