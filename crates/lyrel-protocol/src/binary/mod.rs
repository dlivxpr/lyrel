//! Zero-copy `bytes::Bytes` binary frame router (`demux`) and wire codecs.
//!
//! `FrameTransport` (`0x31`) wraps and unwraps frames above [`demux`].
//! `network_tunnel` runs on a dedicated WebSocket connection and is not dispatched by [`demux`].

pub mod demux;
pub mod diff;
pub mod file_transfer;
pub mod host_route;
pub mod network_tunnel;
pub mod plugin;
pub mod terminal;
