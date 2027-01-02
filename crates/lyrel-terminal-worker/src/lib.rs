//! Detached **Terminal worker** process, self-copy versioning, dual records, private IPC,
//! protocol framing, 2-worker version draining, and cross-platform PTY host.

pub mod atomic_fs;
pub mod backpressure;
pub mod client;
pub mod coalescer;
pub mod framing;
pub mod input_mode;
pub mod ipc;
pub mod kitty_replay;
pub mod launcher;
pub mod palette;
pub mod pty_manager;
pub mod records;
pub mod replay;
pub mod self_copy;
pub mod server;
pub mod versioning;
pub mod vt;
#[cfg(windows)]
pub mod win_security;

pub use backpressure::{BACKPRESSURE_LIMIT_BYTES, SLOW_CLIENT_OUTPUT_THRESHOLD_BYTES};
pub use coalescer::COALESCE_WINDOW;
pub use replay::{CAP_TERMINAL_CHUNKED_REPLAY, REPLAY_CHUNK_BYTES};
pub use vt::{DEFAULT_CATCHUP_HISTORY_LINES, DEFAULT_MAX_HISTORY_BYTES, DEFAULT_MAX_HISTORY_LINES};

use std::time::Duration;

/// Current terminal worker IPC protocol version (starts at `v1`).
pub const TERMINAL_WORKER_PROTOCOL_VERSION: u32 = 1;

/// Maximum serialized frame payload length (`256 MiB`).
pub const MAX_FRAME_BYTES: usize = 256 * 1024 * 1024;

/// Maximum time allowed for a controller to complete the `hello` handshake (`5s`).
pub const HELLO_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Maximum time the `--launch` launcher waits for the worker ready signal (`15s`).
pub const READY_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum total time allotted to launching a detached terminal worker (`20s`).
pub const LAUNCH_TIMEOUT: Duration = Duration::from_secs(20);

/// First-connect orphan timeout when no controller connects after startup (`30s`).
pub const FIRST_CONNECT_TIMEOUT: Duration = Duration::from_millis(30_000);

/// Periodic orphan sweep interval (`10s`).
pub const ORPHAN_SWEEP_INTERVAL: Duration = Duration::from_millis(10_000);

/// Hard cap on simultaneous worker records per `$LYREL_HOME` (includes unreachable, unknown, closing-*).
pub const MAX_WORKERS_PER_HOME: usize = 2;

/// Stable error code when a worker reports a newer or invalid protocol version.
pub const ERR_TERMINAL_WORKER_INCOMPATIBLE: &str = "terminal_worker_incompatible";

/// Stable error code when spawning a new worker would exceed the 2-worker cap.
pub const ERR_TERMINAL_WORKER_CAP_REACHED: &str = "terminal_worker_cap_reached";

/// Stable error code when a draining (`previous`) worker rejects new terminal creation.
pub const ERR_TERMINAL_WORKER_DRAINING: &str = "terminal_worker_draining";

/// Composable CLI entrypoint dispatch ready to be merged into the single-role `lyrel` binary.
pub fn dispatch_cli(args: &[String]) -> Result<(), String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Err(
            "Usage: lyrel-terminal-worker <--launch | --serve --record-id <id>> [options]"
                .to_owned(),
        );
    };
    match first {
        "--launch" => launcher::run_launch_cli(&args[1..]),
        "--serve" => server::run_serve_cli(&args[1..]),
        other => Err(format!("Unknown terminal worker mode: {other}")),
    }
}
