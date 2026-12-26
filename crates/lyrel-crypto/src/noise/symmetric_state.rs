//! Noise spec §5.2 `SymmetricState` for SHA-256 (`HASHLEN = 32`).

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::CryptoError;
use crate::noise::cipher_state::CipherState;

type HmacSha256 = Hmac<Sha256>;

/// SHA-256 digest and chaining-key length in bytes.
pub const HASH_LEN: usize = 32;

/// Noise `SymmetricState` managing chaining key `ck`, transcript hash `h`, and cipher state.
pub struct SymmetricState {
    cipher: CipherState,
    ck: Zeroizing<[u8; HASH_LEN]>,
    h: [u8; HASH_LEN],
}

impl core::fmt::Debug for SymmetricState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SymmetricState")
            .field("cipher", &self.cipher)
            .field("ck", &"<redacted>")
            .field("h", &"<redacted>")
            .finish()
    }
}

impl SymmetricState {
    /// Initializes a `SymmetricState` from a Noise protocol name.
    pub fn new(protocol_name: &str) -> Self {
        let name = protocol_name.as_bytes();
        let h = if name.len() <= HASH_LEN {
            let mut buf = [0u8; HASH_LEN];
            buf[..name.len()].copy_from_slice(name);
            buf
        } else {
            sha256_bytes(&[name])
        };
        let ck = Zeroizing::new(h);
        Self {
            cipher: CipherState::new_empty(),
            ck,
            h,
        }
    }

    /// Mixes input key material into `ck` and updates the cipher key via HKDF2.
    pub fn mix_key(&mut self, input_key_material: &[u8]) {
        let (ck, temp_k) = hkdf2(&self.ck, input_key_material);
        self.ck = ck;
        self.cipher.initialize_key(Some(*temp_k), 0);
    }

    /// Absorbs `data` into the handshake hash `h = SHA256(h || data)`.
    pub fn mix_hash(&mut self, data: &[u8]) {
        self.h = sha256_bytes(&[&self.h, data]);
    }

    /// Returns a copy of the current handshake hash `h`.
    pub fn handshake_hash(&self) -> [u8; HASH_LEN] {
        self.h
    }

    /// Encrypts `plaintext` with `ad = h` and mixes the ciphertext into `h`.
    pub fn encrypt_and_hash(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let ciphertext = self.cipher.encrypt_with_ad(&self.h, plaintext)?;
        self.mix_hash(&ciphertext);
        Ok(ciphertext)
    }

    /// Decrypts `ciphertext` with `ad = h` and mixes the ciphertext into `h`.
    pub fn decrypt_and_hash(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let plaintext = self.cipher.decrypt_with_ad(&self.h, ciphertext)?;
        self.mix_hash(ciphertext);
        Ok(plaintext)
    }

    /// Splits `ck` into two directional transport cipher states and zeroizes handshake state.
    pub fn split(&mut self) -> (CipherState, CipherState) {
        let (k1, k2) = hkdf2(&self.ck, &[]);
        let mut c1 = CipherState::new_empty();
        let mut c2 = CipherState::new_empty();
        c1.initialize_key(Some(*k1), 0);
        c2.initialize_key(Some(*k2), 0);
        self.ck = Zeroizing::new([0u8; HASH_LEN]);
        self.cipher.clear();
        (c1, c2)
    }
}

/// Noise spec §4.3 HKDF with two outputs using HMAC-SHA256.
fn hkdf2(
    chaining_key: &[u8; HASH_LEN],
    input_key_material: &[u8],
) -> (Zeroizing<[u8; HASH_LEN]>, Zeroizing<[u8; HASH_LEN]>) {
    let temp_key = Zeroizing::new(hmac_sha256(chaining_key, &[input_key_material]));
    let output1 = Zeroizing::new(hmac_sha256(&temp_key, &[&[0x01]]));
    let output2 = Zeroizing::new(hmac_sha256(&temp_key, &[output1.as_ref(), &[0x02]]));
    (output1, output2)
}

fn hmac_sha256(key: &[u8; HASH_LEN], parts: &[&[u8]]) -> [u8; HASH_LEN] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(key).expect("HMAC accepts 32-byte key");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn sha256_bytes(parts: &[&[u8]]) -> [u8; HASH_LEN] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}
