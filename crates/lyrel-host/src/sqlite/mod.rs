//! Read-only SQLite browsing on the owning Host.
//!
//! The engine lives in the standalone GUI-free `lyrel-sqlite` crate (one
//! implementation shared by `lyrel-host` and `lyrel-runtime`, ADR-0016 §4);
//! this module re-exports it so `lyrel_host::sqlite` keeps its historical
//! surface. `lyrel-foundation` still owns the wire values, the
//! bounded-lifetime constants and the [`SqliteEngine`] seam. `lyrel-host`
//! keeps its own optional `rusqlite` edge solely for the conformance suite's
//! fixture database writers; browsing itself never writes.

pub use lyrel_sqlite::*;
