//! Read-only SQLite browsing engine hosted inside `lyrel-runtime` for
//! `RemoteHost` SQLite inspection RPCs.

pub use lyrel_foundation::host::sqlite::*;

mod browser;
mod service;

pub use service::SqliteService;
