//! Pure GPUI terminal UI component crate grafted onto `NextTerminal`:
//! pixel box-drawing, CJK smart selection, terminal search, prompt completion,
//! clipboard image paste, hyperlink hover, desktop notifications/AUMID,
//! keyboard input encoding, and glyph outline rendering.
//!
//! Zero dependency on `lyrel-core`, `lyrel-protocol`, or `rio-vt`.
//! Desktop-only: on Linux this crate is an empty rlib so headless workspace
//! builds are unaffected.

#![cfg(any(target_os = "macos", target_os = "windows"))]

#[cfg(target_os = "windows")]
pub mod aumid;
pub mod boxdraw;
pub mod clipboard;
pub mod cmd_editor;
pub mod desktop_notification;
pub mod fps;
pub mod fuzzy;
pub mod glyph;
pub mod highlight;
pub mod input;
pub mod link;
pub mod palette;
pub mod prefill;
pub mod prompt_completion;
pub mod rate_meter;
pub mod reverse_search;
pub mod scrollbar;
pub mod search;
pub mod size;
pub mod smart_select;

pub mod view {
    pub use crate::clipboard::{ClearScrollback, CopySelection, PasteText};
}

pub use size::TermSize;
