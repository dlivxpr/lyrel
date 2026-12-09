//! Pure, non-daemon, GPUI-free shared primitives and C-free Host contract.
//!
//! `lyrel-foundation` sits below L1 kernel crates (`lyrel-runtime`,
//! `lyrel-sftp`) and L2/desktop crates (`lyrel-ui-base`, `lyrel-host`,
//! `lyrel-workbench-editor`, `lyrel-insights`). It has zero dependency on
//! `lyrel-protocol`, `lyrel-core`, `lyrel-runtime`, `lyrel-terminal`, L1 kernel
//! crates, or GPUI.

pub mod asset;
pub mod checksums;
pub mod core;
pub mod host;
#[cfg(feature = "known-hosts")]
pub mod known_hosts;
#[cfg(feature = "proxy")]
pub mod proxy;
pub mod runtime_helpers;
pub mod shell_spec;
pub mod ssh_spec;

/// Environment variable carrying the owning pane identifier; stripped when
/// spawning independent agent/probe subprocesses.
pub const LYREL_PANE_ENV: &str = "LYREL_PANE";

/// Maximum chunk size for buffered stdio stream reads.
pub const STDIO_CHUNK_BYTES: usize = 32 * 1024;
