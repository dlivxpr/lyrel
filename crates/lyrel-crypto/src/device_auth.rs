//! Paseo-compatible Ed25519 **Device** authentication signing transcript helpers.
//!
//! Exact transcript bytes:
//! `paseo-device-auth/1\0{serverId}\0{daemonPublicKeyB64}\0{nonce}`

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

use crate::error::{CryptoError, CryptoErrorCode};

/// Exact versioned prefix for Ed25519 device authentication transcripts.
pub const DEVICE_AUTH_TRANSCRIPT_PREFIX: &str = "paseo-device-auth/1";

/// Builds the exact NUL-separated UTF-8 bytes a device signs to answer `hello.challenge`.
pub fn build_device_auth_transcript(
    server_id: &str,
    daemon_public_key_b64: &str,
    nonce: &str,
) -> Vec<u8> {
    let total = DEVICE_AUTH_TRANSCRIPT_PREFIX.len()
        + 1
        + server_id.len()
        + 1
        + daemon_public_key_b64.len()
        + 1
        + nonce.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(DEVICE_AUTH_TRANSCRIPT_PREFIX.as_bytes());
    out.push(0);
    out.extend_from_slice(server_id.as_bytes());
    out.push(0);
    out.extend_from_slice(daemon_public_key_b64.as_bytes());
    out.push(0);
    out.extend_from_slice(nonce.as_bytes());
    out
}

/// Derives the standard base64-encoded Ed25519 public key from a 32-byte signing key seed.
pub fn ed25519_public_key_b64(signing_key_seed: &[u8; 32]) -> String {
    let signing_key = SigningKey::from_bytes(signing_key_seed);
    STANDARD.encode(signing_key.verifying_key().to_bytes())
}

/// Signs the device auth transcript and returns a standard base64-encoded 64-byte signature.
///
/// `SigningKey` zeroizes its secret material automatically on drop via the `zeroize` feature.
pub fn sign_device_auth(
    signing_key_seed: &[u8; 32],
    server_id: &str,
    daemon_public_key_b64: &str,
    nonce: &str,
) -> String {
    let transcript = build_device_auth_transcript(server_id, daemon_public_key_b64, nonce);
    let signing_key = SigningKey::from_bytes(signing_key_seed);
    let signature: Signature = signing_key.sign(&transcript);
    STANDARD.encode(signature.to_bytes())
}

/// Strictly verifies a standard base64-encoded Ed25519 signature over the device auth transcript.
///
/// Uses `verify_strict` to reject malleable signatures and weak public keys.
pub fn verify_device_auth(
    public_key_b64: &str,
    server_id: &str,
    daemon_public_key_b64: &str,
    nonce: &str,
    signature_b64: &str,
) -> Result<(), CryptoError> {
    let pub_bytes = STANDARD.decode(public_key_b64).map_err(|err| {
        CryptoError::new(
            CryptoErrorCode::InvalidPublicKey,
            format!("invalid device public key base64: {err}"),
        )
    })?;
    let pub_array: [u8; 32] = pub_bytes.try_into().map_err(|_| {
        CryptoError::new(
            CryptoErrorCode::InvalidPublicKey,
            "device public key must be 32 bytes",
        )
    })?;
    let verifying_key = VerifyingKey::from_bytes(&pub_array).map_err(|err| {
        CryptoError::new(
            CryptoErrorCode::InvalidPublicKey,
            format!("invalid Ed25519 public key: {err}"),
        )
    })?;

    let sig_bytes = STANDARD.decode(signature_b64).map_err(|err| {
        CryptoError::new(
            CryptoErrorCode::InvalidSignature,
            format!("invalid device signature base64: {err}"),
        )
    })?;
    let sig_array: [u8; 64] = sig_bytes.try_into().map_err(|_| {
        CryptoError::new(
            CryptoErrorCode::InvalidSignature,
            "device signature must be 64 bytes",
        )
    })?;
    let signature = Signature::from_bytes(&sig_array);

    let transcript = build_device_auth_transcript(server_id, daemon_public_key_b64, nonce);
    verifying_key
        .verify_strict(&transcript, &signature)
        .map_err(|_| {
            CryptoError::new(
                CryptoErrorCode::InvalidSignature,
                "device auth signature verification failed",
            )
        })
}
