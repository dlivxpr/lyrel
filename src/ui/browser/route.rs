//! Host-bound routing and per-Host site-data isolation for the Side Panel
//! browser (`WebView2` on Windows, `WKWebView` on macOS).

use std::path::PathBuf;

use lyrel_foundation::host::HostId;

/// The named site-data partition one Host's pages use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BrowserSiteData {
    /// The profile directory on Windows and the partition identity on macOS.
    pub(crate) dir: PathBuf,
}

impl BrowserSiteData {
    /// Returns the durable per-Host partition directory under the desktop
    /// config root so two Hosts never share cookies or `localStorage`.
    pub(crate) fn for_host(host_id: HostId) -> Self {
        let base =
            lyrel_foundation::core::config::config_dir_path().unwrap_or_else(std::env::temp_dir);
        let dir = base
            .join("browser")
            .join(format!("host-{:016x}", host_id.0));
        Self { dir }
    }
}

/// Derive the `WKWebsiteDataStore` identifier from the full profile path.
/// Like the Windows profile directory, this scopes the store to both the
/// Host and the Lyrel configuration root, including isolated test instances.
#[cfg(target_os = "macos")]
pub(crate) fn site_data_identifier(dir: &std::path::Path) -> [u8; 16] {
    let path = dir.as_os_str().as_encoded_bytes();
    let first = fnv1a64(path, 0xcbf2_9ce4_8422_2325);
    let second = fnv1a64(path, 0x9e37_79b9_7f4a_7c15);
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&first.to_be_bytes());
    bytes[8..].copy_from_slice(&second.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

#[cfg(target_os = "macos")]
fn fnv1a64(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_data_separates_hosts() {
        let local = BrowserSiteData::for_host(HostId::LOCAL);
        let remote = BrowserSiteData::for_host(HostId::from_connection_key("ssh:dev@box:22"));
        assert_ne!(local.dir, remote.dir);
    }
}
