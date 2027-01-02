#[cfg(not(target_arch = "wasm32"))]
mod browser_automation_host_api_integration;
#[cfg(not(target_arch = "wasm32"))]
mod browser_profiles_test;
#[cfg(not(target_arch = "wasm32"))]
mod browser_proxy_integration;
#[cfg(not(target_arch = "wasm32"))]
mod browser_rpc_test;
#[cfg(not(target_arch = "wasm32"))]
mod connected_host_integration;
#[cfg(not(target_arch = "wasm32"))]
mod mcp_usage_daemon_host_api_integration;
#[cfg(not(target_arch = "wasm32"))]
mod relay_transport_integration;
#[cfg(not(target_arch = "wasm32"))]
mod speech_voice_host_api_integration;
