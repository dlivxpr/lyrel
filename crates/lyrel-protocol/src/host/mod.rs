//! The unified `Host` seam and the C-free base implementations behind it.
//!
//! Pure, daemon-free Host primitives and C-free `LocalHost` now live in
//! `lyrel-foundation::host` and are re-exported here during M4 migration
//! alongside the legacy `control` adapter.

pub mod control;

pub use lyrel_foundation::host::*;

const _: () = {
    assert!(
        lyrel_foundation::host::transfer::SEGMENT_BYTES_MAX
            < crate::daemon::protocol::MAX_FRAME as u64
    );
    assert!(
        lyrel_foundation::asset::LEGACY_REMOTE_CONTROL_VERSION
            == crate::daemon::control::CONTROL_VERSION
    );
    assert!(
        lyrel_foundation::asset::LEGACY_REMOTE_PROTOCOL_VERSION
            == crate::daemon::protocol::PROTOCOL_VERSION
    );
};
