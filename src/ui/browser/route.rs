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
        let base = lyrel_foundation::core::config::config_dir_path()
            .unwrap_or_else(std::env::temp_dir);
        let dir = base.join("browser").join(format!("host-{:016x}", host_id.0));
        Self { dir }
    }
}

/// A verified loopback forward for one Host-bound page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct VerifiedForward {
    /// The Host's own origin spelling, e.g. `http://localhost:3000`.
    pub(crate) original_origin: String,
    /// The local origin the forward listens on, e.g. `http://127.0.0.1:53124`.
    pub(crate) forwarded_origin: String,
    pub(crate) local_port: u16,
}

impl VerifiedForward {
    pub(crate) fn new(original_origin: String, local_port: u16) -> Self {
        let scheme = original_origin
            .split("://")
            .next()
            .unwrap_or("http");
        let forwarded_origin = format!("{scheme}://127.0.0.1:{local_port}");
        Self {
            original_origin,
            forwarded_origin,
            local_port,
        }
    }

    pub(crate) fn forwarded_url(&self, original: &str) -> Option<String> {
        rewrite_origin(original, &self.original_origin, &self.forwarded_origin)
    }

    pub(crate) fn original_url(&self, forwarded: &str) -> Option<String> {
        rewrite_origin(forwarded, &self.forwarded_origin, &self.original_origin)
    }
}

/// The route a Host-bound page has at this moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum VerifiedRoute {
    /// The Host shares this machine's loopback (local host or WSL).
    Shared { origin: String },
    /// The address is served by a verified forward.
    Forwarded(VerifiedForward),
}

impl VerifiedRoute {
    pub(crate) fn approved_origin(&self) -> &str {
        match self {
            Self::Shared { origin } => origin,
            Self::Forwarded(forward) => &forward.forwarded_origin,
        }
    }

    pub(crate) fn forwarded_url(&self, url: &str) -> Option<String> {
        match self {
            Self::Shared { origin } => rewrite_origin(url, origin, origin),
            Self::Forwarded(forward) => forward.forwarded_url(url),
        }
    }

    pub(crate) fn original_url(&self, url: &str) -> Option<String> {
        match self {
            Self::Shared { origin } => rewrite_origin(url, origin, origin),
            Self::Forwarded(forward) => forward.original_url(url),
        }
    }
}

fn rewrite_origin(url: &str, from_origin: &str, to_origin: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    let from = url::Url::parse(from_origin).ok()?;
    let to = url::Url::parse(to_origin).ok()?;
    if parsed.scheme() != from.scheme()
        || parsed.host_str() != from.host_str()
        || parsed.port_or_known_default() != from.port_or_known_default()
    {
        return None;
    }
    let mut out = parsed;
    out.set_scheme(to.scheme()).ok()?;
    out.set_host(to.host_str()).ok()?;
    out.set_port(to.port()).ok()?;
    Some(out.into())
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

    #[test]
    fn verified_forward_rewrites_origin_roundtrip() {
        let fwd = VerifiedForward::new("http://localhost:3000".into(), 53124);
        let forwarded = fwd
            .forwarded_url("http://localhost:3000/api/items?a=1")
            .unwrap();
        assert_eq!(forwarded, "http://127.0.0.1:53124/api/items?a=1");
        assert_eq!(
            fwd.original_url(&forwarded).as_deref(),
            Some("http://localhost:3000/api/items?a=1")
        );
    }
}
