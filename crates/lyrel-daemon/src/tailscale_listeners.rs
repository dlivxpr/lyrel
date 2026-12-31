//! Tailscale interface detection and dynamic extra TCP listener management.
//!
//! Ported from Paseo `packages/server/src/server/listeners.ts`:
//! - Detects Tailscale interfaces by name (`tailscale*`) or ULA IPv6 prefix (`fd7a:115c:a1e0:`).
//! - Extracts RFC 6598 CGNAT IPv4 addresses (`100.64.0.0/10`) that are not assigned to another
//!   non-Tailscale interface.
//! - Spawns/stops extra `TcpListener` tasks sharing the same `axum::Router` and persists the
//!   comma-separated `listen` configuration in `DaemonConfigStore`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex};

use axum::Router;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::daemon_config::DaemonConfigStore;

/// Parsed snapshot of Tailscale vs non-Tailscale RFC 6598 IPv4 addresses on this host.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TailscaleNetwork {
    /// IPv4 tailnet addresses (`100.64.0.0/10`) owned exclusively by Tailscale interfaces.
    pub addresses: Vec<String>,
    /// IPv4 `100.64.0.0/10` addresses assigned to non-Tailscale interfaces.
    pub other_addresses: BTreeSet<String>,
}

/// Wire-compatible Tailscale status object returned by `daemon.get_status.response` and
/// `daemon.tailscale.set.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleStatus {
    /// First detected Tailscale IPv4 address, if Tailscale is running.
    pub ip: Option<String>,
    /// Active or configured `<ip>:<port>` endpoint, if any.
    pub address: Option<String>,
    /// One of `"on"`, `"off"`, `"waiting"`, or `"unavailable"`.
    pub state: String,
    /// Optional lock reason (`"main"` or `"launch"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_by: Option<String>,
    /// Source of launch override when `locked_by == "launch"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_by_source: Option<String>,
    /// True when the main listener is a Unix socket / pipe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main_is_socket: Option<bool>,
    /// True when disabling Tailscale would cut the caller's active connection.
    pub disconnects_current_connection: bool,
}

/// Status of a single extra TCP listener.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtraListenerStatus {
    /// Configured `host:port` string.
    pub address: String,
    /// `"listening"` or `"waiting"`.
    pub state: String,
}

/// Combined listen status embedded in `daemon.get_status.response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonListenStatus {
    /// Tailscale status snapshot.
    pub tailscale: TailscaleStatus,
    /// Extra listener statuses.
    pub extra_listeners: Vec<ExtraListenerStatus>,
}

/// Result returned by [`DaemonListenerManager::set_tailscale_enabled`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TailscaleSetResult {
    /// Current Tailscale status after the operation (or unchanged when confirmation is required).
    pub tailscale: TailscaleStatus,
    /// True when turning Tailscale off would disconnect the caller and `confirmed` was false.
    pub confirmation_required: bool,
}

/// Returns `true` for RFC 6598 CGNAT IPv4 addresses (`100.64.0.0/10`).
pub fn is_tailnet_ipv4(addr: &str) -> bool {
    let Ok(ip) = addr.parse::<Ipv4Addr>() else {
        return false;
    };
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

/// Computes a [`TailscaleNetwork`] from `(interface_name, ip_addr)` tuples.
pub fn classify_tailscale_interfaces(entries: &[(String, IpAddr)]) -> TailscaleNetwork {
    let mut by_iface: BTreeMap<String, Vec<IpAddr>> = BTreeMap::new();
    for (name, ip) in entries {
        by_iface.entry(name.clone()).or_default().push(*ip);
    }

    let mut ts_addrs: Vec<String> = Vec::new();
    let mut other_addrs: BTreeSet<String> = BTreeSet::new();
    for (name, addrs) in by_iface {
        let is_ts = name.to_ascii_lowercase().starts_with("tailscale")
            || addrs.iter().any(|ip| {
                matches!(ip, IpAddr::V6(v6) if v6.to_string().to_ascii_lowercase().starts_with("fd7a:115c:a1e0:"))
            });
        for ip in addrs {
            if let IpAddr::V4(v4) = ip {
                let s = v4.to_string();
                if !is_tailnet_ipv4(&s) {
                    continue;
                }
                if is_ts {
                    if !ts_addrs.contains(&s) {
                        ts_addrs.push(s);
                    }
                } else {
                    other_addrs.insert(s);
                }
            }
        }
    }

    ts_addrs.retain(|a| !other_addrs.contains(a));
    TailscaleNetwork {
        addresses: ts_addrs,
        other_addresses: other_addrs,
    }
}

/// Inspects live OS network interfaces for Tailscale tailnet IPv4 addresses.
#[cfg(unix)]
pub fn inspect_tailscale_network() -> TailscaleNetwork {
    use std::ffi::CStr;

    let mut entries: Vec<(String, IpAddr)> = Vec::new();
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 || ifap.is_null() {
            return TailscaleNetwork::default();
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let iface = &*cur;
            if !iface.ifa_name.is_null() && !iface.ifa_addr.is_null() {
                let name = CStr::from_ptr(iface.ifa_name)
                    .to_string_lossy()
                    .into_owned();
                let sa_family = (*iface.ifa_addr).sa_family as i32;
                if sa_family == libc::AF_INET {
                    let sin = &*(iface.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    entries.push((name, IpAddr::V4(ip)));
                } else if sa_family == libc::AF_INET6 {
                    let sin6 = &*(iface.ifa_addr as *const libc::sockaddr_in6);
                    let ip = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    entries.push((name, IpAddr::V6(ip)));
                }
            }
            cur = iface.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }
    classify_tailscale_interfaces(&entries)
}

#[cfg(not(unix))]
pub fn inspect_tailscale_network() -> TailscaleNetwork {
    TailscaleNetwork::default()
}

fn split_listen_extras(listen: &str) -> (String, Vec<String>) {
    let mut parts = listen
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let main = parts.next().unwrap_or_default();
    let mut extras = Vec::new();
    for p in parts {
        if p.parse::<SocketAddr>().is_ok() && !extras.contains(&p) {
            extras.push(p);
        }
    }
    (main, extras)
}

fn is_tailscale_listener_addr(addr: &SocketAddr, network: &TailscaleNetwork) -> bool {
    let host = addr.ip().to_string();
    !network.other_addresses.contains(&host)
        && (network.addresses.contains(&host) || is_tailnet_ipv4(&host))
}

struct ExtraListenerHandle {
    address: String,
    cancel: CancellationToken,
    listening: Arc<std::sync::atomic::AtomicBool>,
}

type NetworkInspector = Arc<dyn Fn() -> TailscaleNetwork + Send + Sync>;

/// Manages the main daemon listener metadata plus dynamic Tailscale extra TCP listeners.
pub struct DaemonListenerManager {
    main_addr: Mutex<Option<SocketAddr>>,
    config: Arc<DaemonConfigStore>,
    inspector: NetworkInspector,
    extras: Mutex<BTreeMap<String, ExtraListenerHandle>>,
    router: Mutex<Option<Router>>,
    shutdown: CancellationToken,
}

impl DaemonListenerManager {
    /// Creates a new manager backed by `config` using live OS interface inspection.
    pub fn new(config: Arc<DaemonConfigStore>, shutdown: CancellationToken) -> Self {
        Self::with_inspector(config, shutdown, Arc::new(inspect_tailscale_network))
    }

    /// Creates a manager with an injectable network inspector for deterministic unit tests.
    pub fn with_inspector(
        config: Arc<DaemonConfigStore>,
        shutdown: CancellationToken,
        inspector: NetworkInspector,
    ) -> Self {
        Self {
            main_addr: Mutex::new(None),
            config,
            inspector,
            extras: Mutex::new(BTreeMap::new()),
            router: Mutex::new(None),
            shutdown,
        }
    }

    /// Attaches the bound main `SocketAddr` and shared `axum::Router`, then activates any
    /// previously persisted extra Tailscale listeners from `daemon_config`.
    pub async fn attach_server(&self, main_addr: SocketAddr, router: Router) {
        *self.main_addr.lock().unwrap_or_else(|e| e.into_inner()) = Some(main_addr);
        *self.router.lock().unwrap_or_else(|e| e.into_inner()) = Some(router);
        let persisted = self
            .config
            .get()
            .get("listen")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned);
        if let Some(listen_str) = persisted {
            let (_, extras) = split_listen_extras(&listen_str);
            self.apply_extras(&extras).await;
        }
    }

    /// Returns the main listener `SocketAddr`, if attached.
    pub fn main_addr(&self) -> Option<SocketAddr> {
        *self.main_addr.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns `true` when `local_endpoint` matches a Tailscale tailnet IPv4 address.
    pub fn is_tailscale_endpoint(&self, local_endpoint: Option<&str>) -> bool {
        let Some(ep) = local_endpoint else {
            return false;
        };
        let Ok(addr) = ep.parse::<SocketAddr>() else {
            return false;
        };
        let host = addr.ip().to_string();
        let network = (self.inspector)();
        !network.other_addresses.contains(&host) && network.addresses.contains(&host)
    }

    fn describe_inner(&self, local_endpoint: Option<&str>) -> (DaemonListenStatus, Vec<String>) {
        let main = self.main_addr();
        let network = (self.inspector)();
        let ip = network.addresses.first().cloned();

        let extra_statuses: Vec<ExtraListenerStatus> = self
            .extras
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|h| ExtraListenerStatus {
                address: h.address.clone(),
                state: if h.listening.load(std::sync::atomic::Ordering::Acquire) {
                    "listening".to_owned()
                } else {
                    "waiting".to_owned()
                },
            })
            .collect();

        let mut configured: Vec<(ExtraListenerStatus, SocketAddr)> = Vec::new();
        for st in &extra_statuses {
            if let Ok(addr) = st.address.parse::<SocketAddr>()
                && is_tailscale_listener_addr(&addr, &network)
            {
                configured.push((st.clone(), addr));
            }
        }

        let current = configured
            .iter()
            .find(|(st, addr)| {
                st.state == "listening" && network.addresses.contains(&addr.ip().to_string())
            })
            .or_else(|| configured.first());

        let main_ts_endpoint = main.and_then(|m| {
            let host = m.ip().to_string();
            if network.addresses.contains(&host) {
                Some(format!("{host}:{}", m.port()))
            } else if matches!(m.ip(), IpAddr::V4(v4) if v4.is_unspecified())
                || matches!(m.ip(), IpAddr::V6(v6) if v6.is_unspecified())
            {
                ip.as_ref().map(|addr| format!("{addr}:{}", m.port()))
            } else {
                None
            }
        });

        let address = main_ts_endpoint
            .clone()
            .or_else(|| current.map(|(_, addr)| addr.to_string()));
        let mut state = if ip.is_some() {
            "off".to_owned()
        } else {
            "unavailable".to_owned()
        };
        if let Some((st, addr)) = current {
            state = if st.state == "listening" && network.addresses.contains(&addr.ip().to_string())
            {
                "on".to_owned()
            } else {
                "waiting".to_owned()
            };
        }
        if main_ts_endpoint.is_some() {
            state = "on".to_owned();
        }

        let locked_by = if main_ts_endpoint.is_some() {
            Some("main".to_owned())
        } else {
            None
        };

        let disconnects_current_connection = locked_by.is_none()
            && local_endpoint.is_some_and(|ep| {
                configured
                    .iter()
                    .any(|(_, addr)| addr.to_string() == ep)
            });

        let configured_addrs = configured.into_iter().map(|(s, _)| s.address).collect();
        (
            DaemonListenStatus {
                tailscale: TailscaleStatus {
                    ip,
                    address,
                    state,
                    locked_by,
                    locked_by_source: None,
                    main_is_socket: None,
                    disconnects_current_connection,
                },
                extra_listeners: extra_statuses,
            },
            configured_addrs,
        )
    }

    /// Computes the current [`DaemonListenStatus`].
    pub fn status(&self, local_endpoint: Option<&str>) -> DaemonListenStatus {
        self.describe_inner(local_endpoint).0
    }

    /// Retries any waiting extra listeners (no-op when none are configured) and returns status.
    pub async fn refresh_status(&self, local_endpoint: Option<&str>) -> DaemonListenStatus {
        let waiting: Vec<String> = self
            .extras
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|h| !h.listening.load(std::sync::atomic::Ordering::Acquire))
            .map(|h| h.address.clone())
            .collect();
        if !waiting.is_empty() {
            self.apply_extras(&waiting).await;
        }
        self.status(local_endpoint)
    }

    /// Turns the Tailscale extra listener on or off and persists `listen` in `DaemonConfigStore`.
    pub async fn set_tailscale_enabled(
        &self,
        enabled: bool,
        local_endpoint: Option<&str>,
        confirmed: bool,
    ) -> Result<TailscaleSetResult, String> {
        let (current, configured_addrs) = self.describe_inner(local_endpoint);
        if current.tailscale.locked_by.is_some() {
            return Err("Tailscale listen address cannot be changed".to_owned());
        }
        let main = self
            .main_addr()
            .ok_or_else(|| "Daemon main listener is not ready".to_owned())?;

        let persisted = self
            .config
            .get()
            .get("listen")
            .and_then(|v| v.as_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| main.to_string());
        let (first, saved) = split_listen_extras(&persisted);
        let main_str = if first.is_empty() {
            main.to_string()
        } else {
            first
        };

        if enabled {
            if !configured_addrs.is_empty() {
                return Ok(TailscaleSetResult {
                    tailscale: current.tailscale,
                    confirmation_required: false,
                });
            }
            let Some(ts_ip) = current.tailscale.ip.clone() else {
                return Err("Tailscale is not running".to_owned());
            };
            let new_addr = format!("{ts_ip}:{}", main.port());
            let mut next_extras = saved.clone();
            if !next_extras.contains(&new_addr) {
                next_extras.push(new_addr.clone());
            }
            let next_listen = std::iter::once(main_str)
                .chain(next_extras.iter().cloned())
                .collect::<Vec<_>>()
                .join(",");
            self.config
                .apply_patch(&json!({ "listen": next_listen }))
                .map_err(|e| e.to_string())?;
            self.apply_extras(&next_extras).await;
            let updated = self.status(local_endpoint);
            return Ok(TailscaleSetResult {
                tailscale: updated.tailscale,
                confirmation_required: false,
            });
        }

        if !confirmed
            && local_endpoint
                .is_some_and(|ep| configured_addrs.iter().any(|a| a == ep))
        {
            return Ok(TailscaleSetResult {
                tailscale: current.tailscale,
                confirmation_required: true,
            });
        }

        let network = (self.inspector)();
        let remaining: Vec<String> = saved
            .into_iter()
            .filter(|entry| {
                entry
                    .parse::<SocketAddr>()
                    .map(|sa| !is_tailscale_listener_addr(&sa, &network))
                    .unwrap_or(true)
            })
            .collect();
        let next_listen = std::iter::once(main_str)
            .chain(remaining.iter().cloned())
            .collect::<Vec<_>>()
            .join(",");
        self.config
            .apply_patch(&json!({ "listen": next_listen }))
            .map_err(|e| e.to_string())?;
        self.apply_extras(&remaining).await;
        let updated = self.status(local_endpoint);
        Ok(TailscaleSetResult {
            tailscale: updated.tailscale,
            confirmation_required: false,
        })
    }

    async fn apply_extras(&self, desired: &[String]) {
        let desired_set: BTreeSet<String> = desired.iter().cloned().collect();
        let to_stop: Vec<ExtraListenerHandle> = {
            let mut guard = self.extras.lock().unwrap_or_else(|e| e.into_inner());
            let keys: Vec<String> = guard
                .keys()
                .filter(|k| !desired_set.contains(*k))
                .cloned()
                .collect();
            keys.into_iter().filter_map(|k| guard.remove(&k)).collect()
        };
        for handle in to_stop {
            handle.cancel.cancel();
        }

        let router_opt = self
            .router
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        for addr_str in desired {
            let already_listening = {
                let guard = self.extras.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .get(addr_str)
                    .is_some_and(|h| h.listening.load(std::sync::atomic::Ordering::Acquire))
            };
            if already_listening {
                continue;
            }
            let Ok(sock_addr) = addr_str.parse::<SocketAddr>() else {
                continue;
            };
            let cancel = self.shutdown.child_token();
            let listening = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let bound = match TcpListener::bind(sock_addr).await {
                Ok(l) => {
                    listening.store(true, std::sync::atomic::Ordering::Release);
                    Some(l)
                }
                Err(_) => None,
            };
            if let (Some(listener), Some(router)) = (bound, router_opt.clone()) {
                let serve_cancel = cancel.clone();
                let flag = Arc::clone(&listening);
                tokio::spawn(async move {
                    let _ = axum::serve(listener, router)
                        .with_graceful_shutdown(async move {
                            serve_cancel.cancelled().await;
                        })
                        .await;
                    flag.store(false, std::sync::atomic::Ordering::Release);
                });
            }
            let old = self
                .extras
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(
                    addr_str.clone(),
                    ExtraListenerHandle {
                        address: addr_str.clone(),
                        cancel,
                        listening,
                    },
                );
            if let Some(prev) = old {
                prev.cancel.cancel();
            }
        }
    }

    /// Cancels all active extra TCP listeners.
    pub fn stop_all(&self) {
        let handles: Vec<ExtraListenerHandle> = {
            let mut guard = self.extras.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard).into_values().collect()
        };
        for h in handles {
            h.cancel.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn classifies_tailscale_interfaces_and_excludes_other_cgnat() {
        let entries = vec![
            (
                "utun5".to_owned(),
                "fd7a:115c:a1e0::1234".parse::<IpAddr>().unwrap(),
            ),
            (
                "utun5".to_owned(),
                "100.64.0.10".parse::<IpAddr>().unwrap(),
            ),
            (
                "eth0".to_owned(),
                "100.64.0.99".parse::<IpAddr>().unwrap(),
            ),
            (
                "eth0".to_owned(),
                "192.168.1.2".parse::<IpAddr>().unwrap(),
            ),
        ];
        let net = classify_tailscale_interfaces(&entries);
        assert_eq!(net.addresses, vec!["100.64.0.10"]);
        assert!(net.other_addresses.contains("100.64.0.99"));
    }

    #[tokio::test]
    async fn tailscale_set_confirms_before_disconnecting_current_endpoint() {
        let dir = TempDir::new().unwrap();
        let cfg = Arc::new(DaemonConfigStore::open(dir.path()));
        let mgr = DaemonListenerManager::with_inspector(
            cfg,
            CancellationToken::new(),
            Arc::new(|| TailscaleNetwork {
                addresses: vec!["127.0.0.1".to_owned()],
                other_addresses: BTreeSet::new(),
            }),
        );
        // Bind main listener to 127.0.0.1:0? Use IPv6 loopback or separate fake IP for non-locked test.
        let main_addr: SocketAddr = "127.0.0.2:6789".parse().unwrap();
        *mgr.main_addr.lock().unwrap() = Some(main_addr);

        let before = mgr.status(None);
        assert_eq!(before.tailscale.state, "off");
        assert_eq!(before.tailscale.ip.as_deref(), Some("127.0.0.1"));

        let on = mgr.set_tailscale_enabled(true, None, false).await.unwrap();
        assert!(!on.confirmation_required);
        assert_eq!(on.tailscale.address.as_deref(), Some("127.0.0.1:6789"));

        let need_confirm = mgr
            .set_tailscale_enabled(false, Some("127.0.0.1:6789"), false)
            .await
            .unwrap();
        assert!(need_confirm.confirmation_required);
        assert_eq!(
            need_confirm.tailscale.address.as_deref(),
            Some("127.0.0.1:6789")
        );

        let confirmed_off = mgr
            .set_tailscale_enabled(false, Some("127.0.0.1:6789"), true)
            .await
            .unwrap();
        assert!(!confirmed_off.confirmation_required);
        assert_eq!(confirmed_off.tailscale.state, "off");
        assert!(confirmed_off.tailscale.address.is_none());
    }
}
