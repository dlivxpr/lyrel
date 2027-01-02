//! Platform-native browser WebView component boundary (`"lyrel/browser-webview"`).
//!
//! - **Windows (`target_os = "windows"`)**: WebView2 composition controller with dedicated
//!   per-`(route, profile)` `userDataFolder`, optional `--proxy-server=socks5://127.0.0.1:<port>`,
//!   controlled OAuth/payment child popup (`NewWindowRequested` preserving `window.opener` and
//!   `postMessage`), Guest-first keyboard isolation (`AcceleratorKeyPressed`), and zero
//!   privileged `window.nsh` host bridge exposed to guests.
//! - **macOS (`target_os = "macos"`)**: deferred boundary module (`WKWebsiteDataStore(forIdentifier:)`
//!   + `WKWebViewConfiguration.proxyConfigurations`).
//! - **Linux (`target_os = "linux"`)**: deferred boundary module (`WebKitNetworkSession`).

#[cfg(target_os = "windows")]
mod automation_driver;
#[cfg(target_os = "windows")]
mod popup_policy;
#[cfg(target_os = "windows")]
mod windows_compositor;

/// Native component specifier consumed by TSX `nativeComponent("lyrel/browser-webview", ...)`.
pub const BROWSER_WEBVIEW_COMPONENT_NAME: &str = "lyrel/browser-webview";

/// Platform registration hook called from `#[native_components(windows)]` at crate root.
#[cfg(target_os = "windows")]
pub fn register_windows_components(components: &nsh_platform_windows::Components) {
    windows_compositor::register(components);
}

/// Deferred macOS `WKWebView` implementation boundary.
///
/// Deferred to macOS host verification.
///
/// Planned native APIs:
/// - Per-`(route, profile)` isolation via `WKWebsiteDataStore(forIdentifier:)`.
/// - Remote host SOCKS5 proxy via `WKWebViewConfiguration.proxyConfigurations` (`NWProxyConfig`).
/// - Controlled child popup via `WKUIDelegate.webView(_:createWebViewWith:for:windowFeatures:)`.
/// - Guest-first keyboard isolation in `WKWebView` subclass `performKeyEquivalent(with:)`.
#[cfg(target_os = "macos")]
pub mod macos_contract {}

/// Deferred Linux `WebKitGTK` implementation boundary.
///
/// Deferred to Linux host verification.
///
/// Planned native APIs:
/// - Per-`(route, profile)` isolation via `WebKitNetworkSession::new(data_dir, cache_dir)`.
/// - Remote host SOCKS5 proxy via `WebKitNetworkProxySettings` (`socks5://127.0.0.1:<port>`).
/// - Controlled child popup via `WebKitWebView::create` signal.
/// - Guest-first keyboard isolation via GTK key event controller (capture phase).
#[cfg(target_os = "linux")]
pub mod linux_contract {}
