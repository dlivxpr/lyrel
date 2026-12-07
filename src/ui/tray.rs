//! Desktop System Tray coordination state & native lifecycle for Lyrel Next.
//!
//! Tracks tray residency (`show_tray_icon`), unread badge count, tooltip text,
//! and tray menu commands (`Show`, `NewWindow`, `ToggleCaffeine`, `Quit`) so
//! closing the last window keeps the process reachable cleanly when tray
//! residency is enabled.

use gpui_kit::{App, BorrowAppContext as _, Global};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction {
    Show,
    NewWindow,
    ToggleCaffeine,
    Quit,
}

/// Process-wide System Tray state installed as a GPUI Global.
#[derive(Clone, Debug)]
pub(crate) struct TrayState {
    enabled: bool,
    tooltip: String,
    unread_count: usize,
}

impl Default for TrayState {
    fn default() -> Self {
        Self {
            enabled: false,
            tooltip: format!("Lyrel Next v{}", env!("CARGO_PKG_VERSION")),
            unread_count: 0,
        }
    }
}

impl Global for TrayState {}

impl TrayState {
    pub(crate) fn init(cx: &mut App, enabled: bool) {
        if !cx.has_global::<Self>() {
            cx.set_global(Self {
                enabled,
                ..Self::default()
            });
        }
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub(crate) fn set_unread_count(&mut self, count: usize) {
        self.unread_count = count;
        self.tooltip = if count == 0 {
            format!("Lyrel Next v{}", env!("CARGO_PKG_VERSION"))
        } else {
            format!("Lyrel Next · {count} unread")
        };
    }

    pub(crate) fn tooltip(&self) -> &str {
        &self.tooltip
    }

    pub(crate) fn unread_count(&self) -> usize {
        self.unread_count
    }

    pub(crate) fn dispatch(action: TrayAction, cx: &mut App) {
        match action {
            TrayAction::Show => crate::ui::windows::reopen(cx),
            TrayAction::NewWindow => crate::ui::windows::open_at(cx, None, None),
            TrayAction::ToggleCaffeine => {
                if cx.has_global::<crate::ui::caffeine::CaffeineState>() {
                    cx.update_global::<crate::ui::caffeine::CaffeineState, _>(|c, _| {
                        c.cycle(false);
                    });
                }
            }
            TrayAction::Quit => cx.quit(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_state_updates_tooltip_with_unread_badge_count() {
        let mut tray = TrayState::default();
        assert!(!tray.is_enabled());
        tray.set_enabled(true);
        assert!(tray.is_enabled());
        tray.set_unread_count(3);
        assert_eq!(tray.unread_count(), 3);
        assert!(tray.tooltip().contains("3 unread"));
        tray.set_unread_count(0);
        assert!(!tray.tooltip().contains("unread"));
    }
}
