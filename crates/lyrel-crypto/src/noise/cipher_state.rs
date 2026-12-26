//! Noise spec §5.1 `CipherState` for ChaCha20-Poly1305.
//!
//! Nonce is 4 zero bytes followed by an 8-byte little-endian `u64` counter starting at `0`.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use zeroize::Zeroizing;

use crate::error::{CryptoError, CryptoErrorCode};

/// Poly1305 authentication tag length in bytes.
pub const NOISE_TAG_BYTES: usize = 16;
/// Maximum Noise message size in bytes (Noise spec §3).
pub const NOISE_MAX_MESSAGE_BYTES: usize = 65_535;
/// Maximum ChaChaPoly counter value; reaching it exhausts the cipher state.
pub const MAX_NONCE: u64 = u64::MAX;

/// Noise `CipherState` for ChaCha20-Poly1305.
pub struct CipherState {
    key: Option<Zeroizing<[u8; 32]>>,
    nonce: u64,
}

impl core::fmt::Debug for CipherState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CipherState")
            .field("has_key", &self.key.is_some())
            .field("key", &"<redacted>")
            .field("nonce", &self.nonce)
            .finish()
    }
}

impl CipherState {
    /// Creates an unkeyed cipher state with counter `0`.
    pub fn new_empty() -> Self {
        Self {
            key: None,
            nonce: 0,
        }
    }

    /// Initializes or replaces the key and counter (dropping any previous key via zeroize).
    pub fn initialize_key(&mut self, key: Option<[u8; 32]>, nonce: u64) {
        self.key = key.map(Zeroizing::new);
        self.nonce = nonce;
    }

    /// Returns whether a key is currently loaded.
    pub fn has_key(&self) -> bool {
        self.key.is_some()
    }

    /// Returns the next counter value.
    pub fn nonce(&self) -> u64 {
        self.nonce
    }

    /// Encrypts `plaintext` with associated data `ad`, reserving the nonce synchronously.
    ///
    /// When unkeyed, returns `plaintext` unchanged per Noise spec §5.1.
    pub fn encrypt_with_ad(&mut self, ad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if self.key.is_none() {
            return Ok(plaintext.to_vec());
        }
        let nonce_bytes = self.take_nonce()?;
        let key = self.key.as_ref().expect("key checked above");
        let cipher = ChaCha20Poly1305::new(key.as_ref().into());
        let nonce = Nonce::from_slice(&nonce_bytes);
        cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext,
                    aad: ad,
                },
            )
            .map_err(|_| {
                CryptoError::new(CryptoErrorCode::AuthenticationFailed, "encryption failed")
            })
    }

    /// Decrypts `ciphertext` with associated data `ad`.
    ///
    /// When unkeyed, returns `ciphertext` unchanged per Noise spec §5.1.
    /// The receive counter advances **only after** AEAD tag verification succeeds.
    pub fn decrypt_with_ad(
        &mut self,
        ad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let Some(key) = self.key.as_ref() else {
            return Ok(ciphertext.to_vec());
        };
        if self.nonce == MAX_NONCE {
            return Err(CryptoError::new(
                CryptoErrorCode::NonceExhausted,
                "nonce exhausted",
            ));
        }
        let nonce_bytes = encode_nonce(self.nonce);
        let cipher = ChaCha20Poly1305::new(key.as_ref().into());
        let nonce = Nonce::from_slice(&nonce_bytes);
        let plaintext = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: ad,
                },
            )
            .map_err(|_| {
                CryptoError::new(
                    CryptoErrorCode::AuthenticationFailed,
                    "authentication failed",
                )
            })?;
        // Only a successful authentication advances the receive counter.
        self.nonce += 1;
        Ok(plaintext)
    }

    /// Reserves the next nonce synchronously so concurrent callers never reuse one.
    fn take_nonce(&mut self) -> Result<[u8; 12], CryptoError> {
        if self.nonce == MAX_NONCE {
            return Err(CryptoError::new(
                CryptoErrorCode::NonceExhausted,
                "nonce exhausted",
            ));
        }
        let nonce = encode_nonce(self.nonce);
        self.nonce += 1;
        Ok(nonce)
    }

    /// Zeroizes key material and exhausts the nonce counter.
    pub fn clear(&mut self) {
        self.key = None; // `Zeroizing` wipes bytes on drop.
        self.nonce = MAX_NONCE;
    }
}

impl Drop for CipherState {
    fn drop(&mut self) {
        self.clear();
    }
}

/// Encodes a Noise ChaChaPoly nonce: 4 zero bytes followed by 8-byte little-endian `n`.
fn encode_nonce(n: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(&n.to_le_bytes());
    nonce
}
