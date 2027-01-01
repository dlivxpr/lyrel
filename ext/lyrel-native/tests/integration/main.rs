#[cfg(not(target_arch = "wasm32"))]
mod browser_profiles_test;
#[cfg(not(target_arch = "wasm32"))]
mod browser_proxy_integration;
#[cfg(not(target_arch = "wasm32"))]
mod browser_rpc_test;
#[cfg(not(target_arch = "wasm32"))]
mod connected_host_integration;
#[cfg(not(target_arch = "wasm32"))]
mod relay_transport_integration;
#[cfg(not(target_arch = "wasm32"))]
mod slice5_host_api_integration;
#[cfg(not(target_arch = "wasm32"))]
mod slice6_host_api_integration;
#[cfg(not(target_arch = "wasm32"))]
mod slice7_host_api_integration;
