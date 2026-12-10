//! Read-only SQLite browsing on the owning Host.
//!
//! `lyrel-foundation` owns the wire values, the bounded-lifetime constants, the
//! operation-scoped [`SqliteCancel`] and the [`SqliteEngine`] seam the Host
//! trait speaks through; this crate owns the engine itself — the bundled-C
//! `rusqlite` read view pool, the identifier-quoting query builder and the
//! read-view tests — as a standalone GUI-free workspace member shared by
//! `lyrel-host` and `lyrel-runtime` (ADR-0016 §4). A full local Host gets
//! [`SqliteService`] injected at construction; the protocol base Host without
//! an engine reports `Unsupported` instead of pretending to browse.

pub use lyrel_foundation::host::sqlite::*;

mod browser;
mod service;

pub use service::{SqliteLimits, SqliteService};

#[cfg(test)]
mod tests;
