//! Protocol version, size caps, watermarks, timing constants, and Lyrel isolation defaults.

/// Paseo `v0.22.4` WebSocket wire protocol version.
pub const WS_PROTOCOL_VERSION: u32 = 1;

/// Time allowed for a newly opened socket to complete the `hello` handshake.
pub const HELLO_TIMEOUT_MS: u64 = 15_000;

/// Application-layer WebSocket keepalive lease duration.
pub const APPLICATION_SOCKET_LEASE_MS: u64 = 45_000;

/// Interval at which the application keepalive lease is checked.
pub const APPLICATION_SOCKET_LEASE_CHECK_INTERVAL_MS: u64 = 10_000;

/// Largest WebSocket message accepted by the daemon (exceeding closes with `1009`).
pub const MAX_WEBSOCKET_MESSAGE_BYTES: usize = 100 * 1024 * 1024;

/// Largest encrypted frame accepted by the relay.
pub const MAX_RELAY_WEBSOCKET_MESSAGE_BYTES: usize = 32 * 1024 * 1024;

/// High-watermark for buffered outbound bytes on a physical socket.
pub const MAX_PHYSICAL_SOCKET_BUFFERED_BYTES: usize = 64 * 1024 * 1024;

/// Maximum UTF-8 byte length of a `host-route` (`0x30`) route ID.
pub const MAX_HOST_ROUTE_ID_BYTES: usize = 256;

/// Maximum `host-route` frame header length (`opcode` + `u16` length + max route ID).
pub const MAX_HOST_ROUTE_HEADER_BYTES: usize = 3 + MAX_HOST_ROUTE_ID_BYTES;

/// Maximum inner payload length carried by a routed `host-route` frame.
pub const MAX_ROUTED_PAYLOAD_BYTES: usize =
    MAX_WEBSOCKET_MESSAGE_BYTES - MAX_HOST_ROUTE_HEADER_BYTES;

/// Maximum logical frame bytes across a relay-bound routed host channel (JSON escaping headroom).
pub const MAX_HOST_CHANNEL_FRAME_BYTES: usize =
    (MAX_RELAY_WEBSOCKET_MESSAGE_BYTES - MAX_HOST_ROUTE_HEADER_BYTES) / 6;

/// Maximum `plugin` (`0x20`–`0x22`) binary frame header length.
///
/// Accounts for `[opcode][idLen u8][id 255][headerLen u16][header 65535]`.
pub const MAX_PLUGIN_FRAME_HEADER_BYTES: usize = 2 + 0xff + 2 + 0xffff;

/// Maximum raw payload bytes carried by a single routed plugin binary frame.
pub const MAX_PLUGIN_PAYLOAD_BYTES: usize =
    MAX_ROUTED_PAYLOAD_BYTES - MAX_PLUGIN_FRAME_HEADER_BYTES;

/// Target batch size when streaming binary diff `Bodies` (`0x41`) frames.
pub const DIFF_BATCH_BYTES: usize = 256 * 1024;

/// Default minimum raw frame size before `FrameTransport` (`0x31`) attempts compression.
pub const DEFAULT_FRAME_COMPRESSION_MIN_BYTES: usize = 1024;

/// Payload size above which runtimes offload frame compression/decompression off the main loop.
pub const ASYNC_CODEC_OFFLOAD_THRESHOLD_BYTES: usize = 256 * 1024;

/// Environment variable overriding Lyrel's isolated data directory (never `~/.paseo`).
pub const LYREL_HOME_ENV: &str = "LYREL_HOME";

/// Default directory name under the user's home directory for Lyrel state.
pub const DEFAULT_LYREL_HOME_DIR_NAME: &str = ".lyrel";

/// Default SQLite database filename under `$LYREL_HOME`.
pub const DEFAULT_LYREL_DB_NAME: &str = "lyrel.db";

/// Default daemon listening port for Lyrel (never Paseo's `6767`).
pub const DEFAULT_LYREL_PORT: u16 = 6789;
