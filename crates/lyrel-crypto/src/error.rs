//! Stable error codes and close-code mappings for `lyrel-crypto`.

use core::fmt;

/// Stable error categories returned by `lyrel-crypto`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CryptoErrorCode {
    /// A supplied DH key did not have the required 32-byte length.
    InvalidKeyLength,
    /// A DH exchange yielded an all-zero shared secret or invalid public key.
    InvalidDhPublicKey,
    /// A handshake message exceeded `NOISE_MAX_MESSAGE_BYTES` (65535 bytes).
    HandshakeMessageTooLarge,
    /// A handshake message ended before required tokens were present.
    HandshakeMessageTruncated,
    /// A handshake message was written or read out of turn.
    HandshakeOutOfTurn,
    /// A handshake operation was attempted after completion or split.
    HandshakeComplete,
    /// `split()` was called before both NK handshake messages completed.
    HandshakeIncomplete,
    /// `split()` was called more than once on the same handshake.
    HandshakeAlreadySplit,
    /// The protected envelope version field `v` is unsupported.
    UnsupportedEnvelopeVersion,
    /// The encrypted handshake parameter payload was not exactly 2 bytes.
    InvalidParamsPayload,
    /// The encrypted handshake parameter version byte is unsupported.
    UnsupportedParamsVersion,
    /// A reserved bit was set in the encrypted handshake parameter flags byte.
    ReservedParamFlagSet,
    /// The responder selected a parameter the initiator did not offer.
    UnofferedParameter,
    /// A re-handshake `hello` differed from the accepted handshake transcript (close code `1008`).
    RehandshakeTranscriptMismatch,
    /// Peer omitted protected E2EE fields; legacy fallback is forbidden (close code `1008`).
    ProtectedModeRequired,
    /// A ChaChaPoly transport counter reached `u64::MAX`.
    NonceExhausted,
    /// AEAD authentication failed or ciphertext was tampered with.
    AuthenticationFailed,
    /// Application frame exceeded the maximum allowed size.
    FrameTooLarge,
    /// Protected record carried zero chunks.
    EmptyRecord,
    /// Protected record ended before the length prefix or ciphertext completed.
    RecordTruncated,
    /// Protected record ended before all expected chunks or bytes were assembled.
    RecordIncomplete,
    /// Protected record contained trailing bytes after the final chunk.
    UnexpectedChunkAfterFinal,
    /// A chunk length prefix was outside valid Noise ciphertext bounds.
    InvalidChunkLength,
    /// A reserved flag bit was set in a protected record chunk header.
    ReservedChunkFlagSet,
    /// A protected record chunk header had an unknown frame kind byte.
    InvalidFrameKind,
    /// The first chunk of a protected record did not set `FLAG_FIRST`.
    MissingFirstFlag,
    /// A non-first chunk of a protected record unexpectedly set `FLAG_FIRST`.
    RepeatedFirstFlag,
    /// A chunk's `FLAG_FINAL` bit disagreed with its position in the record.
    FinalFlagMismatch,
    /// A continuation chunk changed frame kind mid-record.
    FrameKindChanged,
    /// A continuation chunk changed total frame length mid-record.
    FrameLengthChanged,
    /// A chunk's plaintext data length disagreed with the expected chunk size.
    ChunkSizeMismatch,
    /// The first chunk's declared `totalLength` did not match the wire record length.
    RecordLengthMismatch,
    /// A base64 field could not be decoded.
    InvalidBase64,
    /// An Ed25519 signature was malformed or failed strict verification.
    InvalidSignature,
    /// An Ed25519 public key was malformed or invalid.
    InvalidPublicKey,
    /// A text frame payload was not valid UTF-8.
    InvalidUtf8,
    /// A handshake JSON envelope was malformed or unexpected.
    InvalidEnvelope,
    /// An operation was attempted on a closed protected channel.
    ChannelClosed,
}

impl CryptoErrorCode {
    /// Returns the stable snake_case identifier for this error code.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidKeyLength => "invalid_key_length",
            Self::InvalidDhPublicKey => "invalid_dh_public_key",
            Self::HandshakeMessageTooLarge => "handshake_message_too_large",
            Self::HandshakeMessageTruncated => "handshake_message_truncated",
            Self::HandshakeOutOfTurn => "handshake_out_of_turn",
            Self::HandshakeComplete => "handshake_complete",
            Self::HandshakeIncomplete => "handshake_incomplete",
            Self::HandshakeAlreadySplit => "handshake_already_split",
            Self::UnsupportedEnvelopeVersion => "unsupported_envelope_version",
            Self::InvalidParamsPayload => "invalid_params_payload",
            Self::UnsupportedParamsVersion => "unsupported_params_version",
            Self::ReservedParamFlagSet => "reserved_param_flag_set",
            Self::UnofferedParameter => "unoffered_parameter",
            Self::RehandshakeTranscriptMismatch => "rehandshake_transcript_mismatch",
            Self::ProtectedModeRequired => "protected_mode_required",
            Self::NonceExhausted => "nonce_exhausted",
            Self::AuthenticationFailed => "authentication_failed",
            Self::FrameTooLarge => "frame_too_large",
            Self::EmptyRecord => "empty_record",
            Self::RecordTruncated => "record_truncated",
            Self::RecordIncomplete => "record_incomplete",
            Self::UnexpectedChunkAfterFinal => "unexpected_chunk_after_final",
            Self::InvalidChunkLength => "invalid_chunk_length",
            Self::ReservedChunkFlagSet => "reserved_chunk_flag_set",
            Self::InvalidFrameKind => "invalid_frame_kind",
            Self::MissingFirstFlag => "missing_first_flag",
            Self::RepeatedFirstFlag => "repeated_first_flag",
            Self::FinalFlagMismatch => "final_flag_mismatch",
            Self::FrameKindChanged => "frame_kind_changed",
            Self::FrameLengthChanged => "frame_length_changed",
            Self::ChunkSizeMismatch => "chunk_size_mismatch",
            Self::RecordLengthMismatch => "record_length_mismatch",
            Self::InvalidBase64 => "invalid_base64",
            Self::InvalidSignature => "invalid_signature",
            Self::InvalidPublicKey => "invalid_public_key",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::InvalidEnvelope => "invalid_envelope",
            Self::ChannelClosed => "channel_closed",
        }
    }

    /// Returns the browser-safe relay-client / protocol WebSocket close code.
    pub const fn ws_close_code(self) -> u16 {
        match self {
            Self::RehandshakeTranscriptMismatch | Self::ProtectedModeRequired => 1008,
            Self::InvalidSignature | Self::InvalidPublicKey => 4401,
            Self::InvalidKeyLength
            | Self::InvalidDhPublicKey
            | Self::HandshakeMessageTooLarge
            | Self::HandshakeMessageTruncated
            | Self::HandshakeOutOfTurn
            | Self::HandshakeComplete
            | Self::HandshakeIncomplete
            | Self::HandshakeAlreadySplit
            | Self::UnsupportedEnvelopeVersion
            | Self::InvalidParamsPayload
            | Self::UnsupportedParamsVersion
            | Self::ReservedParamFlagSet
            | Self::UnofferedParameter
            | Self::InvalidBase64
            | Self::InvalidEnvelope => 4002,
            Self::NonceExhausted
            | Self::AuthenticationFailed
            | Self::FrameTooLarge
            | Self::EmptyRecord
            | Self::RecordTruncated
            | Self::RecordIncomplete
            | Self::UnexpectedChunkAfterFinal
            | Self::InvalidChunkLength
            | Self::ReservedChunkFlagSet
            | Self::InvalidFrameKind
            | Self::MissingFirstFlag
            | Self::RepeatedFirstFlag
            | Self::FinalFlagMismatch
            | Self::FrameKindChanged
            | Self::FrameLengthChanged
            | Self::ChunkSizeMismatch
            | Self::RecordLengthMismatch
            | Self::InvalidUtf8
            | Self::ChannelClosed => 4003,
        }
    }
}

/// Structured error returned by all fallible operations in `lyrel-crypto`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CryptoError {
    code: CryptoErrorCode,
    message: String,
}

impl CryptoError {
    /// Creates a new error with a stable [`CryptoErrorCode`] and message.
    pub fn new(code: CryptoErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Returns the stable error code.
    pub const fn code(&self) -> CryptoErrorCode {
        self.code
    }

    /// Returns the associated WebSocket close code (relay-client namespace).
    pub const fn ws_close_code(&self) -> u16 {
        self.code.ws_close_code()
    }

    /// Returns the human-readable error message.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the canonical `1008` error for mismatched re-handshake `hello` frames.
    pub fn rehandshake_mismatch() -> Self {
        Self::new(
            CryptoErrorCode::RehandshakeTranscriptMismatch,
            "E2EE re-handshake transcript mismatch",
        )
    }

    /// Returns the canonical `1008` error when a peer fails to offer protected E2EE.
    pub fn protected_mode_required() -> Self {
        Self::new(
            CryptoErrorCode::ProtectedModeRequired,
            "protected endpoint security required",
        )
    }
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

impl std::error::Error for CryptoError {}
