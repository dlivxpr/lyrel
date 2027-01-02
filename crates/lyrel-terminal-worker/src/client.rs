//! Typed controller client for connecting to and driving a detached `lyrel-terminal-worker`.

use std::time::Duration;

use thiserror::Error;

use crate::framing::{
    ControlMessage, FrameError, FrameKind, PtyBinaryFrame, ReplayBinaryFrame, TerminalInfo,
    decode_control, decode_pty_binary, decode_replay_binary, read_frame, write_control,
    write_pty_binary,
};
use crate::ipc::{IpcError, IpcStream, connect_ipc};
use crate::palette::TerminalPaletteSpec;
use crate::vt::VtCommandOutput;

/// Incoming frame decoded from a connected terminal worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingFrame {
    /// UTF-8 JSON control envelope (`0x01`).
    Control(ControlMessage),
    /// Raw binary PTY output payload (`0x02`).
    Pty(PtyBinaryFrame),
    /// Replay binary frame (`0x05` Restore, `0x06` ReplayBegin, `0x07` ReplayData, `0x08` ReplayEnd).
    Replay(ReplayBinaryFrame),
}

/// Handshake metadata returned by [`WorkerClient::connect_and_hello`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloAckInfo {
    /// Worker OS PID.
    pub pid: u32,
    /// Worker reported protocol version.
    pub protocol_version: u32,
}

/// Errors returned by [`WorkerClient`].
#[derive(Debug, Error)]
pub enum ClientError {
    /// Local IPC connection failure.
    #[error("worker client IPC error: {0}")]
    Ipc(#[from] IpcError),
    /// Frame encoding/decoding or transport failure.
    #[error("worker client frame error: {0}")]
    Frame(#[from] FrameError),
    /// IO error.
    #[error("worker client IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Worker rejected the request with a structured error code.
    #[error("worker error [{code}]: {message}")]
    Remote {
        /// Stable machine-readable error code.
        code: String,
        /// Error detail.
        message: String,
    },
    /// Unexpected control message received in response to a synchronous RPC.
    #[error("unexpected response from worker: {0:?}")]
    UnexpectedResponse(Box<ControlMessage>),
}

/// Synchronous controller client speaking the `lyrel-terminal-worker` binary frame protocol.
pub struct WorkerClient {
    stream: IpcStream,
}

impl WorkerClient {
    /// Opens a raw unauthenticated connection (used for handshake failure/timeout testing).
    pub fn connect_raw(endpoint: &str, timeout: Duration) -> Result<Self, ClientError> {
        let stream = connect_ipc(endpoint, timeout)?;
        Ok(Self { stream })
    }

    /// Connects to `endpoint`, sends `hello { secret, protocolVersion }`, and validates `helloAck`.
    pub fn connect_and_hello(
        endpoint: &str,
        secret: &str,
        protocol_version: u32,
        timeout: Duration,
    ) -> Result<(Self, HelloAckInfo), ClientError> {
        let mut client = Self::connect_raw(endpoint, timeout)?;
        client.set_read_timeout(Some(timeout))?;
        client.send_control(&ControlMessage::Hello {
            secret: secret.to_owned(),
            protocol_version,
        })?;
        match client.read_next()? {
            IncomingFrame::Control(ControlMessage::HelloAck {
                pid,
                protocol_version,
            }) => {
                client.set_read_timeout(None)?;
                Ok((
                    client,
                    HelloAckInfo {
                        pid,
                        protocol_version,
                    },
                ))
            }
            IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                Err(ClientError::Remote { code, message })
            }
            IncomingFrame::Control(other) => Err(ClientError::UnexpectedResponse(Box::new(other))),
            IncomingFrame::Pty(_) | IncomingFrame::Replay(_) => Err(
                ClientError::UnexpectedResponse(Box::new(ControlMessage::Error {
                    code: "protocol_violation".to_owned(),
                    message: "received binary frame before helloAck".to_owned(),
                })),
            ),
        }
    }

    /// Sets the read timeout for subsequent [`WorkerClient::read_next`] calls.
    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> Result<(), ClientError> {
        self.stream.set_read_timeout(timeout)?;
        Ok(())
    }

    /// Sends one `0x01` JSON control envelope.
    pub fn send_control(&mut self, msg: &ControlMessage) -> Result<(), ClientError> {
        write_control(&mut self.stream, msg)?;
        Ok(())
    }

    /// Sends raw PTY stdin bytes over a `0x02` binary frame.
    pub fn send_pty_input(&mut self, terminal_slot: u32, data: &[u8]) -> Result<(), ClientError> {
        write_pty_binary(
            &mut self.stream,
            &PtyBinaryFrame {
                terminal_slot,
                revision: 0,
                data: data.to_vec(),
            },
        )?;
        Ok(())
    }

    /// Negotiates connection capabilities (e.g. `"terminal_chunked_replay"`) and slow-client catch-up.
    pub fn set_capabilities(
        &mut self,
        capabilities: &[&str],
        catch_up_on_slow: bool,
    ) -> Result<(bool, bool), ClientError> {
        self.send_control(&ControlMessage::SetCapabilities {
            capabilities: capabilities.iter().map(|s| (*s).to_owned()).collect(),
            catch_up_on_slow,
        })?;
        loop {
            match self.read_next()? {
                IncomingFrame::Control(ControlMessage::SetCapabilitiesAck {
                    chunked_replay,
                    catch_up_on_slow,
                }) => return Ok((chunked_replay, catch_up_on_slow)),
                IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                    return Err(ClientError::Remote { code, message });
                }
                _ => continue,
            }
        }
    }

    /// Requests a flushed, one-shot ANSI replay snapshot for `terminal_id`.
    pub fn request_replay(
        &mut self,
        terminal_id: &str,
        chunked: Option<bool>,
        max_history_lines: Option<usize>,
    ) -> Result<(), ClientError> {
        self.send_control(&ControlMessage::RequestReplay {
            terminal_id: terminal_id.to_owned(),
            chunked,
            max_history_lines,
            plain: false,
        })
    }

    /// Requests a flushed, one-shot plain-text capture snapshot (`FormatOptions::plain().with_scrollback(true)`).
    pub fn request_plain_capture(
        &mut self,
        terminal_id: &str,
        chunked: Option<bool>,
    ) -> Result<(), ClientError> {
        self.send_control(&ControlMessage::RequestReplay {
            terminal_id: terminal_id.to_owned(),
            chunked,
            max_history_lines: None,
            plain: true,
        })
    }

    /// Updates a terminal's default color palette for instant `OSC 10/11/12` replies.
    pub fn set_palette(
        &mut self,
        terminal_id: &str,
        palette: TerminalPaletteSpec,
    ) -> Result<(), ClientError> {
        self.send_control(&ControlMessage::SetPalette {
            terminal_id: terminal_id.to_owned(),
            palette,
        })
    }

    /// Reads the next incoming control, PTY binary, or replay frame.
    pub fn read_next(&mut self) -> Result<IncomingFrame, ClientError> {
        let raw = read_frame(&mut self.stream)?;
        match raw.kind {
            FrameKind::Control => Ok(IncomingFrame::Control(decode_control(&raw.payload)?)),
            FrameKind::PtyBinary => Ok(IncomingFrame::Pty(decode_pty_binary(&raw.payload)?)),
            kind if kind.is_replay() => Ok(IncomingFrame::Replay(decode_replay_binary(
                kind,
                &raw.payload,
            )?)),
            other => Err(ClientError::Frame(FrameError::UnknownKind(other as u8))),
        }
    }

    /// Calls frozen `listTerminals` and waits for its result (skipping async PTY frames).
    pub fn list_terminals(&mut self) -> Result<Vec<TerminalInfo>, ClientError> {
        self.send_control(&ControlMessage::ListTerminals)?;
        loop {
            match self.read_next()? {
                IncomingFrame::Control(ControlMessage::ListTerminalsResult { terminals }) => {
                    return Ok(terminals);
                }
                IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                    return Err(ClientError::Remote { code, message });
                }
                _ => continue,
            }
        }
    }

    /// Calls frozen `setTitle` and waits for acknowledgement.
    pub fn set_title(&mut self, terminal_id: &str, title: &str) -> Result<String, ClientError> {
        self.send_control(&ControlMessage::SetTitle {
            terminal_id: terminal_id.to_owned(),
            title: title.to_owned(),
        })?;
        loop {
            match self.read_next()? {
                IncomingFrame::Control(ControlMessage::SetTitleAck { title, .. }) => {
                    return Ok(title);
                }
                IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                    return Err(ClientError::Remote { code, message });
                }
                _ => continue,
            }
        }
    }

    /// Calls `getCommandOutput` and waits for the most recent OSC 133 **Command zone** snapshot.
    pub fn get_command_output(
        &mut self,
        terminal_id: &str,
    ) -> Result<VtCommandOutput, ClientError> {
        self.send_control(&ControlMessage::GetCommandOutput {
            terminal_id: terminal_id.to_owned(),
        })?;
        loop {
            match self.read_next()? {
                IncomingFrame::Control(ControlMessage::GetCommandOutputResult {
                    output,
                    exit_code,
                    running,
                    truncated,
                    ..
                }) => {
                    return Ok(VtCommandOutput {
                        output,
                        exit_code,
                        running,
                        truncated,
                    });
                }
                IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                    return Err(ClientError::Remote { code, message });
                }
                _ => continue,
            }
        }
    }

    /// Calls frozen `shutdown` and waits for acknowledgement.
    pub fn shutdown(&mut self, reason: Option<&str>) -> Result<(), ClientError> {
        self.send_control(&ControlMessage::Shutdown {
            reason: reason.map(str::to_owned),
        })?;
        loop {
            match self.read_next()? {
                IncomingFrame::Control(ControlMessage::ShutdownAck) => return Ok(()),
                IncomingFrame::Control(ControlMessage::Error { code, message }) => {
                    return Err(ClientError::Remote { code, message });
                }
                _ => continue,
            }
        }
    }
}
