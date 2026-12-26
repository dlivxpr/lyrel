//! Protected-only Noise NK secure channel, 2-byte parameter negotiation,
//! and idempotent re-handshake transcript cache.
//!
//! Security boundary:
//! - Only `protected` (`Noise_NK_25519_ChaChaPoly_SHA256`) sessions are allowed.
//! - Zero legacy NaCl `box` code and zero `requireProtectedSecurity: false` fallback.
//! - Unauthenticated outer `capabilities` on JSON envelopes are ignored.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, CryptoErrorCode};
use crate::noise::{NoiseHandshake, NoiseKeyPair, TransportKeys};
use crate::protected_records::{
    FrameKind, decode_protected_record_with_limit, encode_protected_record,
    protected_record_byte_length,
};

/// Noise NK prologue binding handshakes to Paseo relay E2EE v1.
pub const NOISE_PROLOGUE: &[u8] = b"paseo-relay-e2ee/1";
/// Protected handshake envelope version.
pub const PROTECTED_ENVELOPE_VERSION: u32 = 1;
/// Encrypted 2-byte handshake parameter version byte.
pub const PARAMS_VERSION: u8 = 0x01;
/// Parameter flag indicating raw binary ciphertext WebSocket frames.
pub const PARAM_FLAG_BINARY_CIPHERTEXT: u8 = 0x01;
const PARAM_FLAGS_KNOWN: u8 = PARAM_FLAG_BINARY_CIPHERTEXT;

/// Default anti-OOM limit for reassembled protected frames (32 MiB, matching Paseo relay limit).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;
/// Close code when protected mode is required or a re-handshake transcript mismatches.
pub const PROTECTED_MODE_REQUIRED_CLOSE_CODE: u16 = 1008;
/// Close code for mismatched re-handshake `hello` frames.
pub const REHANDSHAKE_REJECTION_CODE: u16 = 1008;
/// Browser-safe close code for client-side protected handshake failures.
pub const PROTECTED_HANDSHAKE_FAILED_CLOSE_CODE: u16 = 4002;
/// Browser-safe close code for client-side protected record failures.
pub const PROTECTED_RECORD_FAILED_CLOSE_CODE: u16 = 4003;
/// Daemon-side close code for protected record failures.
pub const DAEMON_RECORD_FAILURE_CLOSE_CODE: u16 = 1011;
/// Canonical close reason for mismatched re-handshake `hello` transcripts.
pub const REHANDSHAKE_MISMATCH_CLOSE_REASON: &str = "E2EE re-handshake transcript mismatch";

/// Negotiated parameters carried inside the encrypted 2-byte Noise handshake payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedParams {
    /// Whether protected records travel as raw binary frames (`true`) or base64 text (`false`).
    pub binary_ciphertext: bool,
}

/// Encodes handshake parameters into the exact 2-byte wire payload.
pub fn encode_params(params: NegotiatedParams) -> [u8; 2] {
    [
        PARAMS_VERSION,
        if params.binary_ciphertext {
            PARAM_FLAG_BINARY_CIPHERTEXT
        } else {
            0
        },
    ]
}

/// Decodes and strictly validates the encrypted 2-byte handshake parameter payload.
pub fn decode_params(payload: &[u8]) -> Result<NegotiatedParams, CryptoError> {
    if payload.len() != 2 {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidParamsPayload,
            "invalid parameter payload",
        ));
    }
    if payload[0] != PARAMS_VERSION {
        return Err(CryptoError::new(
            CryptoErrorCode::UnsupportedParamsVersion,
            "unsupported parameter version",
        ));
    }
    if (payload[1] & !PARAM_FLAGS_KNOWN) != 0 {
        return Err(CryptoError::new(
            CryptoErrorCode::ReservedParamFlagSet,
            "reserved parameter flag set",
        ));
    }
    Ok(NegotiatedParams {
        binary_ciphertext: (payload[1] & PARAM_FLAG_BINARY_CIPHERTEXT) != 0,
    })
}

/// Transport wire representation of a protected record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtectedWireFrame {
    /// Raw binary protected record.
    Binary(Vec<u8>),
    /// Standard base64 text protected record.
    Base64Text(String),
}

/// Decrypted application frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodedApplicationFrame {
    /// Strictly validated UTF-8 text frame.
    Text(String),
    /// Raw binary frame.
    Binary(Vec<u8>),
}

/// Result of handling a retransmitted `e2ee_hello` after the channel is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryOutcome {
    /// Exact transcript match: resend cached `e2ee_ready` without resetting transport counters.
    ResendReady(String),
    /// Ignored (initiator never answers `e2ee_hello`).
    Ignore,
}

#[derive(Serialize, Deserialize)]
struct ProtectedEnvelope {
    v: u32,
    message: String,
}

#[derive(Serialize)]
struct OutboundHelloEnvelope {
    #[serde(rename = "type")]
    kind: &'static str,
    protected: ProtectedEnvelope,
}

#[derive(Serialize)]
struct OutboundReadyEnvelope {
    #[serde(rename = "type")]
    kind: &'static str,
    protected: ProtectedEnvelope,
}

/// Inbound handshake envelope parser. Intentionally ignores any unauthenticated `capabilities`.
#[derive(Deserialize)]
struct InboundHandshakeEnvelope {
    #[serde(rename = "type")]
    kind: String,
    protected: Option<ProtectedEnvelope>,
}

struct RetryTranscript {
    hello_text: String,
    ready_text: String,
}

/// Client-side protected Noise NK handshake state.
pub struct ClientHandshake {
    noise: NoiseHandshake,
    offered: NegotiatedParams,
}

impl core::fmt::Debug for ClientHandshake {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ClientHandshake")
            .field("noise", &self.noise)
            .field("offered", &self.offered)
            .finish()
    }
}

impl ClientHandshake {
    /// Starts a protected Noise NK handshake and returns `(state, hello_json)`.
    pub fn start(
        remote_static: [u8; 32],
        ephemeral: NoiseKeyPair,
        offered: NegotiatedParams,
    ) -> Result<(Self, String), CryptoError> {
        let mut noise = NoiseHandshake::new_initiator(remote_static, NOISE_PROLOGUE, ephemeral);
        let msg1 = noise.write_message(&encode_params(offered))?;
        let hello = OutboundHelloEnvelope {
            kind: "e2ee_hello",
            protected: ProtectedEnvelope {
                v: PROTECTED_ENVELOPE_VERSION,
                message: STANDARD.encode(msg1),
            },
        };
        let hello_json = serde_json::to_string(&hello).map_err(|err| {
            CryptoError::new(
                CryptoErrorCode::InvalidEnvelope,
                format!("failed to serialize hello envelope: {err}"),
            )
        })?;
        Ok((Self { noise, offered }, hello_json))
    }

    /// Consumes `e2ee_ready` JSON, rejects offer expansion, and opens a [`ProtectedChannel`].
    pub fn accept_ready(mut self, ready_json: &str) -> Result<ProtectedChannel, CryptoError> {
        let envelope = parse_protected_envelope(ready_json, "e2ee_ready")?;
        let msg2 = decode_base64(&envelope.message)?;
        let selected = decode_params(&self.noise.read_message(&msg2)?)?;
        if selected.binary_ciphertext && !self.offered.binary_ciphertext {
            return Err(CryptoError::new(
                CryptoErrorCode::UnofferedParameter,
                "daemon selected an unoffered parameter",
            ));
        }
        let keys = self.noise.split()?;
        Ok(ProtectedChannel {
            keys,
            params: selected,
            retry: None,
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
            closed: false,
        })
    }
}

/// Daemon-side protected Noise NK handshake helper.
pub struct DaemonHandshake;

impl DaemonHandshake {
    /// Accepts a protected `e2ee_hello` JSON frame and returns `(channel, ready_json)`.
    ///
    /// Rejects any `e2ee_hello` missing `protected` with close code `1008`.
    /// Ignores any unauthenticated outer `capabilities` field.
    pub fn accept_hello(
        local_static: NoiseKeyPair,
        ephemeral: NoiseKeyPair,
        hello_json: &str,
    ) -> Result<(ProtectedChannel, String), CryptoError> {
        let envelope = parse_protected_envelope(hello_json, "e2ee_hello")?;
        let mut noise = NoiseHandshake::new_responder(local_static, NOISE_PROLOGUE, ephemeral);
        let msg1 = decode_base64(&envelope.message)?;
        let offered = decode_params(&noise.read_message(&msg1)?)?;
        let selected = NegotiatedParams {
            binary_ciphertext: offered.binary_ciphertext,
        };
        let msg2 = noise.write_message(&encode_params(selected))?;
        let ready = OutboundReadyEnvelope {
            kind: "e2ee_ready",
            protected: ProtectedEnvelope {
                v: PROTECTED_ENVELOPE_VERSION,
                message: STANDARD.encode(msg2),
            },
        };
        let ready_json = serde_json::to_string(&ready).map_err(|err| {
            CryptoError::new(
                CryptoErrorCode::InvalidEnvelope,
                format!("failed to serialize ready envelope: {err}"),
            )
        })?;
        let keys = noise.split()?;
        Ok((
            ProtectedChannel {
                keys,
                params: selected,
                retry: Some(RetryTranscript {
                    hello_text: hello_json.to_owned(),
                    ready_text: ready_json.clone(),
                }),
                max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
                closed: false,
            },
            ready_json,
        ))
    }
}

/// Authenticated, protected-only Noise NK transport channel.
pub struct ProtectedChannel {
    keys: TransportKeys,
    params: NegotiatedParams,
    retry: Option<RetryTranscript>,
    max_frame_bytes: usize,
    closed: bool,
}

impl core::fmt::Debug for ProtectedChannel {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ProtectedChannel")
            .field("keys", &self.keys)
            .field("params", &self.params)
            .field("has_retry_cache", &self.retry.is_some())
            .field("max_frame_bytes", &self.max_frame_bytes)
            .field("closed", &self.closed)
            .finish()
    }
}

impl Drop for ProtectedChannel {
    fn drop(&mut self) {
        self.close();
    }
}

impl ProtectedChannel {
    /// Overrides the maximum reassembled application frame size in bytes.
    pub fn with_max_frame_bytes(mut self, max_frame_bytes: usize) -> Self {
        self.max_frame_bytes = max_frame_bytes;
        self
    }

    /// Returns whether the channel is open.
    pub fn is_open(&self) -> bool {
        !self.closed
    }

    /// Returns negotiated transport parameters.
    pub fn params(&self) -> NegotiatedParams {
        self.params
    }

    /// Returns the outbound Noise counter value.
    pub fn send_nonce(&self) -> u64 {
        self.keys.send.nonce()
    }

    /// Returns the inbound Noise counter value.
    pub fn receive_nonce(&self) -> u64 {
        self.keys.receive.nonce()
    }

    /// Encrypts a UTF-8 text frame using the negotiated wire encoding.
    pub fn encrypt_text(&mut self, text: &str) -> Result<ProtectedWireFrame, CryptoError> {
        self.encrypt(FrameKind::Text, text.as_bytes())
    }

    /// Encrypts a raw binary frame using the negotiated wire encoding.
    pub fn encrypt_binary(&mut self, data: &[u8]) -> Result<ProtectedWireFrame, CryptoError> {
        self.encrypt(FrameKind::Binary, data)
    }

    fn encrypt(&mut self, kind: FrameKind, data: &[u8]) -> Result<ProtectedWireFrame, CryptoError> {
        if self.closed {
            return Err(CryptoError::new(
                CryptoErrorCode::ChannelClosed,
                "channel closed",
            ));
        }
        let wire = match encode_protected_record(kind, data, &mut self.keys.send) {
            Ok(wire) => wire,
            Err(err) => {
                self.close();
                return Err(err);
            }
        };
        if self.params.binary_ciphertext {
            Ok(ProtectedWireFrame::Binary(wire))
        } else {
            Ok(ProtectedWireFrame::Base64Text(STANDARD.encode(wire)))
        }
    }

    /// Decrypts a wire frame into an application frame, closing the channel on any failure.
    pub fn decrypt_frame(
        &mut self,
        wire: &ProtectedWireFrame,
    ) -> Result<DecodedApplicationFrame, CryptoError> {
        if self.closed {
            return Err(CryptoError::new(
                CryptoErrorCode::ChannelClosed,
                "channel closed",
            ));
        }
        let decoded_bytes;
        let record_slice = match wire {
            ProtectedWireFrame::Binary(bytes) => bytes.as_slice(),
            ProtectedWireFrame::Base64Text(text) => match decode_base64(text) {
                Ok(bytes) => {
                    decoded_bytes = bytes;
                    decoded_bytes.as_slice()
                }
                Err(err) => {
                    self.close();
                    return Err(err);
                }
            },
        };
        let frame = match decode_protected_record_with_limit(
            record_slice,
            &mut self.keys.receive,
            self.max_frame_bytes,
        ) {
            Ok(frame) => frame,
            Err(err) => {
                self.close();
                return Err(err);
            }
        };
        match frame.kind {
            FrameKind::Text => match String::from_utf8(frame.data) {
                Ok(text) => Ok(DecodedApplicationFrame::Text(text)),
                Err(_) => {
                    self.close();
                    Err(CryptoError::new(
                        CryptoErrorCode::InvalidUtf8,
                        "invalid UTF-8 in text frame",
                    ))
                }
            },
            FrameKind::Binary => Ok(DecodedApplicationFrame::Binary(frame.data)),
        }
    }

    /// Handles a retransmitted `e2ee_hello` after the channel is open.
    ///
    /// On the daemon side, an exact transcript match returns the cached `e2ee_ready`
    /// without resetting transport nonces; any mismatch closes the channel and returns
    /// close code `1008` (`"E2EE re-handshake transcript mismatch"`).
    pub fn handle_rehandshake_hello(
        &mut self,
        hello_text: &str,
    ) -> Result<RetryOutcome, CryptoError> {
        if self.closed {
            return Err(CryptoError::new(
                CryptoErrorCode::ChannelClosed,
                "channel closed",
            ));
        }
        let Some(ref retry) = self.retry else {
            return Ok(RetryOutcome::Ignore);
        };
        if hello_text == retry.hello_text {
            return Ok(RetryOutcome::ResendReady(retry.ready_text.clone()));
        }
        self.close();
        Err(CryptoError::rehandshake_mismatch())
    }

    /// Ignores a duplicate `e2ee_ready` received after the channel is open.
    pub fn handle_duplicate_ready(&self) {}

    /// Zeroizes all transport keys, clears cached transcripts, and marks the channel closed.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.keys.clear();
        self.retry = None;
    }
}

/// Returns the outbound wire length for a plaintext frame of `plaintext_bytes`.
pub fn outbound_wire_byte_length(
    plaintext_bytes: u64,
    binary_ciphertext: bool,
) -> Result<u64, CryptoError> {
    let wire_bytes = protected_record_byte_length(plaintext_bytes)?;
    if binary_ciphertext {
        return Ok(wire_bytes);
    }
    wire_bytes
        .div_ceil(3)
        .checked_mul(4)
        .ok_or_else(|| CryptoError::new(CryptoErrorCode::FrameTooLarge, "base64 length overflow"))
}

fn parse_protected_envelope(
    raw_json: &str,
    expected_type: &str,
) -> Result<ProtectedEnvelope, CryptoError> {
    let parsed: InboundHandshakeEnvelope = serde_json::from_str(raw_json).map_err(|err| {
        CryptoError::new(
            CryptoErrorCode::InvalidEnvelope,
            format!("invalid handshake envelope: {err}"),
        )
    })?;
    if parsed.kind != expected_type {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidEnvelope,
            format!("expected {expected_type} envelope"),
        ));
    }
    let Some(envelope) = parsed.protected else {
        return Err(CryptoError::protected_mode_required());
    };
    if envelope.v != PROTECTED_ENVELOPE_VERSION {
        return Err(CryptoError::new(
            CryptoErrorCode::UnsupportedEnvelopeVersion,
            "unsupported protected envelope version",
        ));
    }
    if envelope.message.is_empty() {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidEnvelope,
            "empty protected handshake message",
        ));
    }
    Ok(envelope)
}

fn decode_base64(input: &str) -> Result<Vec<u8>, CryptoError> {
    STANDARD.decode(input).map_err(|err| {
        CryptoError::new(
            CryptoErrorCode::InvalidBase64,
            format!("invalid base64 payload: {err}"),
        )
    })
}
