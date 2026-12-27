//! Pure keepalive timer policy, foreground-resume dual `5s` window probe (with OS
//! suspend/sleep discard), and strict separation between per-RPC timeout and connection death.

use std::time::Duration;

use crate::error::{connection_lost_error, rpc_timeout_error};

/// Interval for top-level WebSocket keepalive `{"type":"ping"}` frames (`10s`).
pub const WS_KEEPALIVE_PING_INTERVAL: Duration = Duration::from_secs(10);

/// Duration of each foreground-resume liveness probe window (`5s`).
pub const RESUME_PROBE_WINDOW: Duration = Duration::from_secs(5);

/// Number of consecutive valid (non-suspend) probe windows required to declare a socket dead.
pub const RESUME_PROBE_REQUIRED_WINDOWS: u8 = 2;

/// Wall-vs-monotonic clock drift threshold treated as OS suspend/sleep (`2s`).
pub const SUSPEND_DRIFT_THRESHOLD_MS: u64 = 2_000;

/// Monotonic overrun threshold beyond the target window treated as suspend/freeze (`2s`).
pub const SUSPEND_OVERRUN_THRESHOLD_MS: u64 = 2_000;

/// Deterministic clock sample combining monotonic and wall-clock timestamps in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockSample {
    /// Monotonic elapsed milliseconds (may pause during OS suspend on some platforms).
    pub monotonic_ms: u64,
    /// Wall-clock milliseconds since UNIX epoch (advances across OS suspend/sleep).
    pub wall_ms: u64,
}

/// Outcome of evaluating a single foreground-resume probe window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// Window has not finished yet; keep waiting for inbound traffic / pong.
    Pending,
    /// Inbound frame or pong arrived; connection is healthy and probe resets.
    Healthy,
    /// Window spanned OS suspend/sleep; discarded cleanly without counting toward failure.
    DiscardedSuspend {
        /// Number of valid consecutive failed windows still recorded (unchanged).
        consecutive_failures: u8,
    },
    /// First valid `5s` window expired with no traffic; start the second `5s` window.
    WindowFailedWaitSecond {
        /// Always `1` (or `< RESUME_PROBE_REQUIRED_WINDOWS`).
        consecutive_failures: u8,
    },
    /// Both consecutive valid `5s` windows expired; reconnect immediately with zero backoff.
    ConfirmedDead {
        /// Zero-backoff delay (`Duration::ZERO`).
        reconnect_backoff: Duration,
    },
}

/// Foreground-resume dual `5s` window liveness probe state machine.
///
/// Any window whose wall-clock advance diverges from monotonic time (or overruns the
/// window duration significantly due to OS sleep/process freeze) is discarded rather
/// than counting toward socket death.
#[derive(Debug, Clone)]
pub struct DualWindowProbe {
    window_ms: u64,
    drift_threshold_ms: u64,
    overrun_threshold_ms: u64,
    required_windows: u8,
    window_start: Option<ClockSample>,
    consecutive_failures: u8,
}

impl Default for DualWindowProbe {
    fn default() -> Self {
        Self::new(
            RESUME_PROBE_WINDOW,
            SUSPEND_DRIFT_THRESHOLD_MS,
            SUSPEND_OVERRUN_THRESHOLD_MS,
        )
    }
}

impl DualWindowProbe {
    /// Creates a new dual-window probe with explicit window and suspend thresholds.
    pub fn new(window: Duration, drift_threshold_ms: u64, overrun_threshold_ms: u64) -> Self {
        Self {
            window_ms: window.as_millis() as u64,
            drift_threshold_ms,
            overrun_threshold_ms,
            required_windows: RESUME_PROBE_REQUIRED_WINDOWS,
            window_start: None,
            consecutive_failures: 0,
        }
    }

    /// Starts (or restarts) a probe cycle on foreground resume.
    pub fn begin_resume(&mut self, now: ClockSample) {
        self.window_start = Some(now);
        self.consecutive_failures = 0;
    }

    /// Current consecutive valid failed windows recorded (`0`, `1`, or `2`).
    pub fn consecutive_failures(&self) -> u8 {
        self.consecutive_failures
    }

    /// Whether a probe cycle is currently active.
    pub fn is_active(&self) -> bool {
        self.window_start.is_some()
    }

    /// Records inbound traffic or a keepalive `pong`, proving the connection alive.
    pub fn on_inbound_activity(&mut self) -> ProbeOutcome {
        self.window_start = None;
        self.consecutive_failures = 0;
        ProbeOutcome::Healthy
    }

    /// Advances the probe to `now` when no inbound frame has arrived since `window_start`.
    pub fn poll(&mut self, now: ClockSample) -> ProbeOutcome {
        let Some(start) = self.window_start else {
            return ProbeOutcome::Pending;
        };

        let mono_elapsed = now.monotonic_ms.saturating_sub(start.monotonic_ms);
        let wall_elapsed = now.wall_ms.saturating_sub(start.wall_ms);

        // Detect OS suspend / sleep either by wall-clock jumping ahead of monotonic clock
        // (common on macOS/iOS/Linux CLOCK_MONOTONIC) or by an extreme overrun where the
        // process was frozen well past the window deadline (Windows / browser tab throttle).
        let clock_drift = wall_elapsed.abs_diff(mono_elapsed);
        let wall_jumped = clock_drift > self.drift_threshold_ms;
        let window_overran = mono_elapsed
            > self.window_ms.saturating_add(self.overrun_threshold_ms)
            || wall_elapsed > self.window_ms.saturating_add(self.overrun_threshold_ms);

        if wall_jumped || window_overran {
            // Discard this suspend-tainted window and restart a clean window from `now`.
            self.window_start = Some(now);
            return ProbeOutcome::DiscardedSuspend {
                consecutive_failures: self.consecutive_failures,
            };
        }

        if mono_elapsed < self.window_ms {
            return ProbeOutcome::Pending;
        }

        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= self.required_windows {
            self.window_start = None;
            ProbeOutcome::ConfirmedDead {
                reconnect_backoff: Duration::ZERO,
            }
        } else {
            self.window_start = Some(now);
            ProbeOutcome::WindowFailedWaitSecond {
                consecutive_failures: self.consecutive_failures,
            }
        }
    }
}

/// Classification of an in-flight RPC when resolving timeout vs disconnect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InFlightFailureAction {
    /// Fail only this RPC call; keep the physical connection healthy and open.
    TimeoutKeepConnection {
        /// Encoded `RPC_TIMEOUT` error string.
        error: String,
    },
    /// Disconnect happened during a non-idempotent write; return `DAEMON_CONNECTION_LOST`
    /// with `outcome: "unknown"` and `server_id`. Caller MUST NOT auto-replay.
    ConnectionLostUnknownOutcome {
        /// Encoded `DAEMON_CONNECTION_LOST` error string.
        error: String,
        /// Always `false` — non-idempotent writes must never auto-replay.
        auto_replay: bool,
    },
    /// Disconnect happened during a safe read / idempotent call.
    ConnectionLostIdempotent {
        /// Encoded `DAEMON_CONNECTION_LOST` error string.
        error: String,
    },
}

/// Evaluates whether an in-flight RPC failure kills the connection or returns unknown outcome.
pub fn classify_rpc_timeout(
    server_id: Option<&str>,
    request_id: &str,
    timeout_ms: u64,
) -> InFlightFailureAction {
    InFlightFailureAction::TimeoutKeepConnection {
        error: rpc_timeout_error(server_id, Some(request_id), timeout_ms),
    }
}

/// Evaluates a physical socket disconnect for an in-flight RPC.
///
/// Non-idempotent writes NEVER auto-replay and return `DAEMON_CONNECTION_LOST`
/// with `outcome: "unknown"` and `server_id`.
pub fn classify_connection_loss(
    server_id: &str,
    request_id: &str,
    idempotent: bool,
    reason: &str,
) -> InFlightFailureAction {
    let error = connection_lost_error(server_id, Some(request_id), reason);
    if idempotent {
        InFlightFailureAction::ConnectionLostIdempotent { error }
    } else {
        InFlightFailureAction::ConnectionLostUnknownOutcome {
            error,
            auto_replay: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(mono_ms: u64, wall_ms: u64) -> ClockSample {
        ClockSample {
            monotonic_ms: mono_ms,
            wall_ms,
        }
    }

    #[test]
    fn dual_5s_probe_confirms_dead_only_after_two_clean_windows() {
        let mut probe = DualWindowProbe::default();
        probe.begin_resume(sample(1_000, 100_000));

        assert_eq!(probe.poll(sample(5_999, 104_999)), ProbeOutcome::Pending);
        assert_eq!(
            probe.poll(sample(6_000, 105_000)),
            ProbeOutcome::WindowFailedWaitSecond {
                consecutive_failures: 1
            }
        );
        // Mid-way through second 5s window.
        assert_eq!(probe.poll(sample(10_500, 109_500)), ProbeOutcome::Pending);
        // End of second 5s window -> confirmed dead, zero backoff!
        assert_eq!(
            probe.poll(sample(11_000, 110_000)),
            ProbeOutcome::ConfirmedDead {
                reconnect_backoff: Duration::ZERO
            }
        );
    }

    #[test]
    fn dual_5s_probe_discards_window_spanning_os_suspend_wall_jump() {
        let mut probe = DualWindowProbe::default();
        probe.begin_resume(sample(1_000, 100_000));

        // First clean 5s window fails.
        assert_eq!(
            probe.poll(sample(6_000, 105_000)),
            ProbeOutcome::WindowFailedWaitSecond {
                consecutive_failures: 1
            }
        );

        // Second window spans a 60s OS suspend (wall jumped +60s while monotonic paused +5s).
        assert_eq!(
            probe.poll(sample(11_000, 165_000)),
            ProbeOutcome::DiscardedSuspend {
                consecutive_failures: 1
            }
        );
        // Must NOT have declared dead yet!
        assert!(probe.is_active());
        assert_eq!(probe.consecutive_failures(), 1);

        // A clean 5s window right after resume now completes window #2.
        assert_eq!(
            probe.poll(sample(16_000, 170_000)),
            ProbeOutcome::ConfirmedDead {
                reconnect_backoff: Duration::ZERO
            }
        );
    }

    #[test]
    fn dual_5s_probe_discards_window_with_extreme_monotonic_overrun() {
        let mut probe = DualWindowProbe::default();
        probe.begin_resume(sample(0, 50_000));

        // Process frozen for 25s (both monotonic and wall advanced 25s).
        assert_eq!(
            probe.poll(sample(25_000, 75_000)),
            ProbeOutcome::DiscardedSuspend {
                consecutive_failures: 0
            }
        );
        assert_eq!(probe.consecutive_failures(), 0);

        // Inbound pong arrives during the fresh window -> healthy!
        assert_eq!(probe.on_inbound_activity(), ProbeOutcome::Healthy);
        assert!(!probe.is_active());
    }

    #[test]
    fn rpc_timeout_is_strictly_separated_from_connection_loss_and_no_auto_replay() {
        let timeout_action = classify_rpc_timeout(Some("srv_abc"), "req_1", 15_000);
        match timeout_action {
            InFlightFailureAction::TimeoutKeepConnection { error } => {
                assert!(error.contains("RPC_TIMEOUT"));
                assert!(error.contains("connection remains open"));
                assert!(!error.contains("DAEMON_CONNECTION_LOST"));
            }
            other => panic!("expected TimeoutKeepConnection, got {other:?}"),
        }

        let lost_action = classify_connection_loss("srv_abc", "req_2", false, "socket EOF");
        match lost_action {
            InFlightFailureAction::ConnectionLostUnknownOutcome { error, auto_replay } => {
                assert!(!auto_replay);
                assert!(error.contains("DAEMON_CONNECTION_LOST"));
                assert!(error.contains("\"outcome\":\"unknown\""));
                assert!(error.contains("\"serverId\":\"srv_abc\""));
                assert!(error.contains("\"retryable\":false"));
            }
            other => panic!("expected ConnectionLostUnknownOutcome, got {other:?}"),
        }
    }
}
