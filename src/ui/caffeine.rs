//! Process-wide Caffeine keep-awake control (`Off` / `AlwaysOn` / `WhileAgentsWork`).
//!
//! Backed by [`native::SleepHold`]: `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)`
//! on Windows and `IOPMAssertionCreateWithName(PreventUserIdleSystemSleep)` on macOS.
//! Display sleep and screen lock always stay under system policy.

mod native;

#[cfg(test)]
pub(crate) use native::force_failure_for_test;

use gpui_kit::{App, Global};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CaffeineMode {
    #[default]
    Off,
    AlwaysOn,
    WhileAgentsWork,
}

impl CaffeineMode {
    #[allow(dead_code)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "Caffeine: Off",
            Self::AlwaysOn => "Caffeine: On",
            Self::WhileAgentsWork => "Caffeine: Agents",
        }
    }

    pub(crate) fn next(self) -> Self {
        match self {
            Self::Off => Self::AlwaysOn,
            Self::AlwaysOn => Self::WhileAgentsWork,
            Self::WhileAgentsWork => Self::Off,
        }
    }
}

/// Process-wide Caffeine state installed as a GPUI Global.
#[derive(Default)]
pub(crate) struct CaffeineState {
    mode: CaffeineMode,
    guard: Option<native::SleepHold>,
    last_error: Option<String>,
}

impl Global for CaffeineState {}

impl CaffeineState {
    pub(crate) fn init(cx: &mut App) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self::default());
        }
    }

    pub(crate) fn mode(&self) -> CaffeineMode {
        self.mode
    }

    pub(crate) fn is_held(&self) -> bool {
        self.guard.is_some()
    }

    pub(crate) fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub(crate) fn set_mode(&mut self, mode: CaffeineMode, any_agent_working: bool) {
        self.mode = mode;
        self.reconcile(any_agent_working);
    }

    pub(crate) fn cycle(&mut self, any_agent_working: bool) -> CaffeineMode {
        let next = self.mode.next();
        self.set_mode(next, any_agent_working);
        next
    }

    pub(crate) fn reconcile(&mut self, any_agent_working: bool) {
        let want_hold = match self.mode {
            CaffeineMode::Off => false,
            CaffeineMode::AlwaysOn => true,
            CaffeineMode::WhileAgentsWork => any_agent_working,
        };
        if want_hold && self.guard.is_none() {
            match native::SleepHold::acquire("Lyrel Caffeine keep-awake") {
                Ok(hold) => {
                    self.guard = Some(hold);
                    self.last_error = None;
                }
                Err(err) => {
                    self.last_error = Some(err);
                }
            }
        } else if !want_hold && let Some(mut hold) = self.guard.take() {
            match hold.release() {
                Ok(()) => {
                    self.last_error = None;
                }
                Err(err) => {
                    self.guard = Some(hold);
                    self.last_error = Some(err);
                }
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        self.mode = CaffeineMode::Off;
        self.reconcile(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caffeine_state_acquires_releases_and_surfaces_injected_failure() {
        let mut state = CaffeineState::default();
        assert_eq!(state.mode(), CaffeineMode::Off);
        assert!(!state.is_held());

        state.set_mode(CaffeineMode::AlwaysOn, false);
        assert!(state.is_held());
        assert!(state.last_error().is_none());

        state.set_mode(CaffeineMode::WhileAgentsWork, false);
        assert!(!state.is_held());
        state.reconcile(true);
        assert!(state.is_held());

        state.reset();
        assert!(!state.is_held());

        force_failure_for_test(true);
        state.set_mode(CaffeineMode::AlwaysOn, false);
        force_failure_for_test(false);
        assert!(!state.is_held());
        assert!(state.last_error().is_some());
    }
}
