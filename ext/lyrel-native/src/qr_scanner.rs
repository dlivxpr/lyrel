//! Mobile native camera QR scanner bridge contract.
//!
//! Desktop (`windows`, `macos`, `linux`) and Web (`wasm32`) platforms honestly report
//! `isAvailable() === false` and return `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` so the UI
//! presents paste-link and QR image-pick fallbacks. On iOS/Android, the native host shell
//! registers a real camera bridge callback via [`register_mobile_qr_scanner`] (or returns
//! `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` when no native camera handler is attached).

use nsh_core::prelude::*;

use crate::error::feature_unavailable_error;
use crate::qr_codec::{ParsedPairingLinkDto, parse_pairing_link_dto};

/// Signature for a platform-registered native mobile camera QR scanner callback.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub type MobileScannerFn = fn() -> Result<String, String>;

#[cfg(any(target_os = "ios", target_os = "android"))]
static MOBILE_SCANNER: std::sync::OnceLock<MobileScannerFn> = std::sync::OnceLock::new();

/// Registers the iOS/Android native camera QR scanner handler before TSX invokes `QrScanner`.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn register_mobile_qr_scanner(handler: MobileScannerFn) {
    let _ = MOBILE_SCANNER.set(handler);
}

/// Returns the normalized platform identifier reported by [`QrScanner::platform_hint`].
pub const fn platform_hint_str() -> &'static str {
    #[cfg(target_arch = "wasm32")]
    {
        "web"
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "ios"))]
    {
        "ios"
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "android"))]
    {
        "android"
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "windows"))]
    {
        "windows"
    }
    #[cfg(all(not(target_arch = "wasm32"), target_os = "macos"))]
    {
        "macos"
    }
    #[cfg(all(
        not(target_arch = "wasm32"),
        not(any(
            target_os = "ios",
            target_os = "android",
            target_os = "windows",
            target_os = "macos"
        ))
    ))]
    {
        "linux"
    }
}

/// Returns `true` only on iOS/Android when a real native camera scanner handler is registered.
pub fn is_scanner_available() -> bool {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        MOBILE_SCANNER.get().is_some()
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        false
    }
}

/// Invokes the native camera QR scanner when available, or fails honestly with
/// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` so TSX displays paste/image-pick fallback UI.
pub fn scan_pairing_qr_impl() -> Result<ParsedPairingLinkDto, String> {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let Some(scanner) = MOBILE_SCANNER.get() else {
            return Err(feature_unavailable_error(
                "QrScanner.scanPairingQr",
                "native mobile camera QR scanner is not attached in this host build; use paste link or QR image upload",
            ));
        };
        let raw_payload = scanner()?;
        parse_pairing_link_dto(&raw_payload)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let _ = parse_pairing_link_dto;
        let platform = platform_hint_str();
        Err(feature_unavailable_error(
            "QrScanner.scanPairingQr",
            &format!(
                "native camera QR scanning is unavailable on platform '{platform}'; use paste link or QR image upload"
            ),
        ))
    }
}

/// Native mobile camera QR scanner bridge contract exposed to TSX.
///
/// Desktop and Web builds report `isAvailable() === false` and return
/// `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` from `scanPairingQr()`.
#[module]
pub struct QrScanner;

#[module]
impl QrScanner {
    /// Returns `true` only when a native iOS/Android camera QR scanner bridge is attached.
    pub fn is_available() -> bool {
        is_scanner_available()
    }

    /// Returns the current runtime platform hint (`"ios"`, `"android"`, `"windows"`, `"macos"`,
    /// `"linux"`, or `"web"`).
    pub fn platform_hint() -> String {
        platform_hint_str().to_owned()
    }

    /// Opens the native camera scanner to scan a **Pairing invitation** QR code and returns a
    /// validated [`ParsedPairingLinkDto`].
    ///
    /// Returns `ERR_FEATURE_UNAVAILABLE_ON_PLATFORM` on Desktop/Web or when no mobile camera
    /// bridge is attached.
    pub async fn scan_pairing_qr() -> Result<ParsedPairingLinkDto, String> {
        scan_pairing_qr_impl()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CODE_FEATURE_UNAVAILABLE_ON_PLATFORM;

    #[test]
    fn desktop_scanner_honestly_reports_unavailable() {
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            assert!(!is_scanner_available());
            let err = scan_pairing_qr_impl().unwrap_err();
            assert!(
                err.starts_with(CODE_FEATURE_UNAVAILABLE_ON_PLATFORM),
                "unexpected error: {err}"
            );
            assert!(!platform_hint_str().is_empty());
        }
    }
}
