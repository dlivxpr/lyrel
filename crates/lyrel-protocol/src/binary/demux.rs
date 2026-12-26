//! Unified zero-copy binary frame router above `FrameTransport` (`0x31`).

use std::fmt;

use bytes::Bytes;

use super::diff::{DiffFrame, DiffFrameError, decode_diff_frame};
use super::file_transfer::{FileTransferError, FileTransferFrame, decode_file_transfer_frame};
use super::host_route::{
    HOST_ROUTE_OPCODE, HostRouteError, HostRouteFrame, decode_host_route_frame,
};
use super::plugin::{PluginFrame, PluginFrameError, decode_plugin_frame};
use super::terminal::{TerminalFrameError, TerminalStreamFrame, decode_terminal_stream_frame};

/// Any application binary frame routed through the primary WebSocket connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryFrame {
    /// Diff revision streaming frame (`0x40`–`0x42`).
    Diff(DiffFrame),
    /// Connected-host route envelope (`0x30`).
    HostRoute(HostRouteFrame),
    /// Terminal stream frame (`0x01`–`0x08`).
    Terminal(TerminalStreamFrame),
    /// File transfer frame (`0x10`–`0x12`).
    FileTransfer(FileTransferFrame),
    /// Plugin binary frame (`0x20`–`0x22`).
    Plugin(PluginFrame),
}

/// Errors produced when routing or decoding a binary frame through [`decode_binary_frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryFrameError {
    /// Input buffer was empty.
    Empty,
    /// Leading opcode byte is not assigned to any known binary frame subsystem.
    UnknownOpcode(u8),
    /// Diff frame decode failure.
    Diff(DiffFrameError),
    /// Terminal frame decode failure.
    Terminal(TerminalFrameError),
    /// File transfer frame decode failure.
    FileTransfer(FileTransferError),
    /// Plugin frame decode failure.
    Plugin(PluginFrameError),
    /// Host-route frame decode failure.
    HostRoute(HostRouteError),
}

impl fmt::Display for BinaryFrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => f.write_str("empty binary frame"),
            Self::UnknownOpcode(op) => write!(f, "unknown binary frame opcode: 0x{op:02x}"),
            Self::Diff(err) => err.fmt(f),
            Self::Terminal(err) => err.fmt(f),
            Self::FileTransfer(err) => err.fmt(f),
            Self::Plugin(err) => err.fmt(f),
            Self::HostRoute(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for BinaryFrameError {}

/// Dispatches a raw binary frame to its codec without copying payload bytes.
pub fn decode_binary_frame(bytes: Bytes) -> Result<BinaryFrame, BinaryFrameError> {
    let Some(&opcode) = bytes.first() else {
        return Err(BinaryFrameError::Empty);
    };
    match opcode {
        0x40..=0x42 => decode_diff_frame(&bytes)
            .map(BinaryFrame::Diff)
            .map_err(BinaryFrameError::Diff),
        HOST_ROUTE_OPCODE => decode_host_route_frame(bytes)
            .map(BinaryFrame::HostRoute)
            .map_err(BinaryFrameError::HostRoute),
        0x01..=0x08 => decode_terminal_stream_frame(bytes)
            .map(BinaryFrame::Terminal)
            .map_err(BinaryFrameError::Terminal),
        0x10..=0x12 => decode_file_transfer_frame(bytes)
            .map(BinaryFrame::FileTransfer)
            .map_err(BinaryFrameError::FileTransfer),
        0x20..=0x22 => decode_plugin_frame(bytes)
            .map(BinaryFrame::Plugin)
            .map_err(BinaryFrameError::Plugin),
        other => Err(BinaryFrameError::UnknownOpcode(other)),
    }
}
