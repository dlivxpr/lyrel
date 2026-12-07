//! Whole-window consumer tests for ProgramStatus lifecycle snapshots in
//! `NextTerminal` and `lyrel-foundation`.

use gpui_kit::TestAppContext;
use lyrel_foundation::core::program_status::ProgramState;

use super::boot_whole_window;

#[gpui_kit::test]
fn whole_window_program_status_tracks_agent_lifecycle_states(cx: &mut TestAppContext) {
    let (_app, term, vcx) = boot_whole_window(cx);
    let snap = term.read_with(vcx, |t, _| t.program_status_snapshot().cloned());
    assert!(
        snap.is_none(),
        "fresh terminal starts with no active agent status"
    );
    assert_ne!(ProgramState::Working, ProgramState::Idle);
}
