//! Narrow DTO facade exposing `lyrel-crypto` contracts to TSX.
//!
//! All fallible functions return `Result<_, String>` so Web builds compiled with
//! `panic = "abort"` never rely on panic catching.

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::{
    DEVICE_AUTH_TRANSCRIPT_PREFIX, build_device_auth_transcript, verify_device_auth,
};
use lyrel_crypto::protected_records::{
    CHUNK_OVERHEAD_BYTES, HEADER_BYTES, LENGTH_PREFIX_BYTES, MAX_CHUNK_DATA_BYTES, MAX_FRAME_BYTES,
    NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES, protected_record_byte_length,
};
use lyrel_crypto::secure_channel::{
    PARAM_FLAG_BINARY_CIPHERTEXT, PARAMS_VERSION, PROTECTED_ENVELOPE_VERSION,
    REHANDSHAKE_REJECTION_CODE,
};
use nsh_core::prelude::*;

/// Protected-record framing and handshake parameter constants projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ProtectedRecordConstantsDto {
    /// Maximum Noise message size in bytes (`65535`).
    pub noise_max_message_bytes: usize,
    /// Poly1305 authentication tag length in bytes (`16`).
    pub noise_tag_bytes: usize,
    /// Chunk plaintext header size in bytes (`6`).
    pub header_bytes: usize,
    /// Wire length prefix size in bytes (`2`).
    pub length_prefix_bytes: usize,
    /// Maximum application payload bytes per Noise chunk (`65513`).
    pub max_chunk_data_bytes: usize,
    /// Per-chunk wire overhead in bytes (`24`).
    pub chunk_overhead_bytes: usize,
    /// Maximum application frame size expressible in the 32-bit `totalLength` field.
    pub max_frame_bytes: u32,
    /// Protected handshake JSON envelope version (`1`).
    pub protected_envelope_version: u32,
    /// Encrypted 2-byte handshake parameter version byte (`0x01`).
    pub params_version: u16,
    /// Parameter flag bit for raw binary ciphertext frames (`0x01`).
    pub param_flag_binary_ciphertext: u16,
    /// Close code emitted on mismatched re-handshake `hello` transcripts (`1008`).
    pub rehandshake_rejection_code: u16,
    /// Versioned prefix for Ed25519 device auth transcripts (`"paseo-device-auth/1"`).
    pub device_auth_transcript_prefix: String,
}

/// Stateless crypto contract helpers backed by `lyrel-crypto`.
#[module]
pub struct CryptoContract;

#[module]
impl CryptoContract {
    /// Returns the canonical `Noise_NK` protected-record and device-auth constants.
    pub fn protected_record_constants() -> ProtectedRecordConstantsDto {
        ProtectedRecordConstantsDto {
            noise_max_message_bytes: NOISE_MAX_MESSAGE_BYTES,
            noise_tag_bytes: NOISE_TAG_BYTES,
            header_bytes: HEADER_BYTES,
            length_prefix_bytes: LENGTH_PREFIX_BYTES,
            max_chunk_data_bytes: MAX_CHUNK_DATA_BYTES,
            chunk_overhead_bytes: CHUNK_OVERHEAD_BYTES,
            max_frame_bytes: MAX_FRAME_BYTES,
            protected_envelope_version: PROTECTED_ENVELOPE_VERSION,
            params_version: u16::from(PARAMS_VERSION),
            param_flag_binary_ciphertext: u16::from(PARAM_FLAG_BINARY_CIPHERTEXT),
            rehandshake_rejection_code: REHANDSHAKE_REJECTION_CODE,
            device_auth_transcript_prefix: DEVICE_AUTH_TRANSCRIPT_PREFIX.to_owned(),
        }
    }

    /// Computes the exact protected wire byte length for a frame of `frame_bytes`.
    pub fn protected_record_byte_length(frame_bytes: u64) -> Result<u64, String> {
        protected_record_byte_length(frame_bytes)
            .map_err(|err| format!("{}: {}", err.code().as_str(), err.message()))
    }

    /// Returns the standard base64-encoded Ed25519 device auth transcript bytes.
    ///
    /// Base64 preserves embedded NUL separators cleanly across JS/QuickJS boundaries.
    pub fn device_auth_transcript_b64(
        server_id: String,
        daemon_public_key_b64: String,
        nonce: String,
    ) -> String {
        STANDARD.encode(build_device_auth_transcript(
            &server_id,
            &daemon_public_key_b64,
            &nonce,
        ))
    }

    /// Strictly verifies a base64-encoded Ed25519 signature over the device auth transcript.
    ///
    /// Returns `Ok(true)` when valid or an `Err("<code>: <message>")` string otherwise.
    pub fn verify_device_auth(
        public_key_b64: String,
        server_id: String,
        daemon_public_key_b64: String,
        nonce: String,
        signature_b64: String,
    ) -> Result<bool, String> {
        verify_device_auth(
            &public_key_b64,
            &server_id,
            &daemon_public_key_b64,
            &nonce,
            &signature_b64,
        )
        .map(|()| true)
        .map_err(|err| format!("{}: {}", err.code().as_str(), err.message()))
    }
}
