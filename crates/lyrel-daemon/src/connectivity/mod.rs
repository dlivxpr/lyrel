//! Daemon connectivity domain: connected hosts, hub enrollment, local IPC,
//! network tunnels, owned subscriptions, proxy, receipts, relay, tailscale, and tunnels.

pub mod connected_hosts;
pub mod hub_controller;
pub mod ipc;
pub mod network_tunnel;
pub mod owned_subscriptions;
pub mod proxy;
pub mod receipts;
pub mod relay_transport;
pub mod tailscale_listeners;
pub mod tunnels;
