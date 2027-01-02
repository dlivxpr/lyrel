//! Pure Rust, `wasm32`-clean Paseo `v0.22.4` wire protocol core contracts.
//!
//! This crate has zero `nsh-core`, zero `tokio`, and zero OS I/O dependencies.

pub mod binary;
pub mod capabilities;
pub mod close_codes;
pub mod compat_registry;
pub mod connection_offer;
pub mod envelope;
pub mod extension_tags;
pub mod forge_manifest;
pub mod frame_transport;
pub mod invite_links;
pub mod limits;
pub mod plugin_manifest;
pub mod project_config;
pub mod session;
pub mod validation;
