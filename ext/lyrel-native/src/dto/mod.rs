//! Domain-organized cross-language DTOs, JSON builders, and pure parsers for `lyrel-native`.
//!
//! All submodules are `wasm32`-clean with zero panics and preserve flat re-exports at the
//! crate root so TSX imports remain unchanged.

use serde_json::Value;

use crate::error::{CODE_RPC_ERROR, coded_error};

pub mod access_pairing;
pub mod automation;
pub mod browser;
pub mod fs_transfer;
pub mod git_forge;
pub mod hosts_hub;
pub mod mcp_tunnels;
pub mod plugins_auth;
pub mod projects_workspaces;
pub mod providers;
pub mod speech_voice;
pub mod usage_daemon;

pub(crate) fn payload_of(resp: &Value) -> &Value {
    resp.get("payload").unwrap_or(resp)
}

pub(crate) fn opt_str(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}

pub(crate) fn req_str_lossy(v: &Value, key: &str) -> String {
    opt_str(v, key).unwrap_or_default()
}

pub(crate) fn req_str(v: &Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            coded_error(
                CODE_RPC_ERROR,
                format!("response missing string field '{key}'"),
                false,
            )
        })
}

pub(crate) fn opt_bool(v: &Value, key: &str) -> Option<bool> {
    v.get(key).and_then(Value::as_bool)
}

pub(crate) fn opt_f64(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64)
}

pub(crate) fn opt_u16(v: &Value, key: &str) -> Option<u16> {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
}

pub(crate) fn opt_u32(v: &Value, key: &str) -> u32 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0) as u32
}

pub(crate) fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

pub(crate) fn opt_str_vec(v: &Value, key: &str) -> Option<Vec<String>> {
    v.get(key).and_then(Value::as_array).map(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .map(ToOwned::to_owned)
            .collect()
    })
}

pub(crate) fn str_vec(v: &Value, key: &str) -> Vec<String> {
    opt_str_vec(v, key).unwrap_or_default()
}
