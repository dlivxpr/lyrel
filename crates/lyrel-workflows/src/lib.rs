//! Pure Rust, `wasm32`-clean, zero-closure Durable Workflow IR, YAML compiler,
//! cycle-safety validator, and deterministic state machine engine.
//!
//! This crate has zero closures/eval, zero `nsh-core`, zero `tokio`, and zero
//! OS, database, or async runtime dependencies.

pub mod conflict;
pub mod duration;
pub mod expression;
pub mod ir;
pub mod machine;
pub mod outcomes;
pub mod routes;
pub mod validator;
pub mod yaml;
