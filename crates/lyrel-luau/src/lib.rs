//! Sandboxed Dual-Half Luau plugin runtime (`host.luau` / `window.luau`),
//! fail-closed `plugin.toml` capability manifest, quota guards, and offline
//! static checker for Lyrel M3b (#620).

pub mod check;
pub mod host;
pub mod manifest;
pub mod sandbox;
pub mod window;

use std::time::Duration;

use anyhow::Result;
use mlua::Lua;

/// Host-half synchronous call quota (50 ms, ADR-0011).
pub const HOST_SYNC_TIMEOUT: Duration = Duration::from_millis(50);

/// Host-half asynchronous call quota (2 s, auto-cancelled on reload/unload, ADR-0011).
pub const HOST_ASYNC_TIMEOUT: Duration = Duration::from_secs(2);

/// Host-half per-plugin memory cap (32 MiB, ADR-0011).
pub const HOST_PLUGIN_MEMORY_BYTES: usize = 32 * 1024 * 1024;

/// Host-half global memory cap across all loaded plugins (128 MiB, ADR-0011).
pub const HOST_GLOBAL_MEMORY_BYTES: usize = 128 * 1024 * 1024;

/// Per-worker host command queue depth; excess callers fail fast as "busy"
/// instead of piling up behind a stalled worker.
pub const HOST_WORKER_QUEUE_DEPTH: usize = 16;

/// Slack added to a call's own time budget when waiting for its reply, so a
/// queued-but-healthy command is not mistaken for a stalled worker.
pub const HOST_CALL_SLACK: Duration = Duration::from_millis(100);

/// Host-half `lyrel.fs.read` cap per call (4 MiB, ADR-0011 hardening).
pub const HOST_FS_READ_MAX_BYTES: usize = 4 * 1024 * 1024;

/// Host-half `lyrel.process.exec` combined stdout/stderr cap (1 MiB).
pub const HOST_PROCESS_EXEC_OUTPUT_BYTES: usize = 1024 * 1024;

/// Window-half per-callback time quota (2 ms, ADR-0011).
pub const WINDOW_CALLBACK_TIMEOUT: Duration = Duration::from_millis(2);

/// Window-half total UI frame budget across all plugins (4 ms, ADR-0011).
pub const WINDOW_FRAME_BUDGET: Duration = Duration::from_millis(4);

/// Window-half per-plugin memory cap (16 MiB, ADR-0011).
pub const WINDOW_PLUGIN_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// Window-half global memory cap across all loaded plugins (64 MiB, ADR-0011).
pub const WINDOW_GLOBAL_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Smoke-test entry point verifying vendored Luau VM initialization and sandbox
/// mode.
pub fn luau_version_banner() -> Result<String> {
    let lua = Lua::new();
    lua.sandbox(true)?;
    let result: String = lua.load("return _VERSION").eval()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vendored_luau_initializes_in_sandbox_mode() {
        let ver = luau_version_banner().expect("vendored Luau VM should start");
        assert!(
            ver.contains("Luau"),
            "expected Luau version banner, got {ver}"
        );
    }
}
