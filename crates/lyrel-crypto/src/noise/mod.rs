//! Conforming `Noise_NK_25519_ChaChaPoly_SHA256` (Noise Protocol Framework rev 34).
//!
//! Only the `NK` handshake pattern is provided: the daemon's static X25519 key
//! is the responder's `s`, known to the initiator out of band.
//!
//! ```text
//! NK:
//!   <- s
//!   ...
//!   -> e, es
//!   <- e, ee
//! ```

pub mod cipher_state;
pub mod symmetric_state;

pub use cipher_state::{CipherState, MAX_NONCE, NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES};

use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::error::{CryptoError, CryptoErrorCode};
use crate::noise::symmetric_state::SymmetricState;

/// Noise protocol name implemented by this crate.
pub const NOISE_NK_PROTOCOL_NAME: &str = "Noise_NK_25519_ChaChaPoly_SHA256";
/// X25519 key and shared-secret length in bytes.
pub const DH_BYTES: usize = 32;

/// X25519 key pair whose secret key is zeroized on drop and redacted in `Debug`.
pub struct NoiseKeyPair {
    public_key: [u8; DH_BYTES],
    secret_key: Zeroizing<[u8; DH_BYTES]>,
}

impl Clone for NoiseKeyPair {
    fn clone(&self) -> Self {
        Self {
            public_key: self.public_key,
            secret_key: self.secret_key.clone(),
        }
    }
}

impl core::fmt::Debug for NoiseKeyPair {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NoiseKeyPair")
            .field("public_key", &self.public_key)
            .field("secret_key", &"<redacted>")
            .finish()
    }
}

impl NoiseKeyPair {
    /// Derives an X25519 key pair from caller-supplied 32-byte secret key material.
    ///
    /// Note: callers are responsible for sourcing fresh cryptographically secure
    /// random bytes on their platform (this crate intentionally avoids OS RNG).
    pub fn from_secret_bytes(secret_key: [u8; DH_BYTES]) -> Self {
        let secret = StaticSecret::from(secret_key);
        let public = PublicKey::from(&secret);
        Self {
            public_key: public.to_bytes(),
            secret_key: Zeroizing::new(secret_key),
        }
    }

    /// Returns the 32-byte public key.
    pub fn public_key(&self) -> &[u8; DH_BYTES] {
        &self.public_key
    }

    /// Returns the 32-byte secret key explicitly for controlled persistence or testing.
    pub fn secret_key_bytes(&self) -> &[u8; DH_BYTES] {
        &self.secret_key
    }
}

/// Transport cipher states derived by [`NoiseHandshake::split`].
#[derive(Debug)]
pub struct TransportKeys {
    /// Outbound cipher state (initiator→responder or responder→initiator).
    pub send: CipherState,
    /// Inbound cipher state.
    pub receive: CipherState,
}

impl TransportKeys {
    /// Zeroizes both transport cipher states and exhausts their counters.
    pub fn clear(&mut self) {
        self.send.clear();
        self.receive.clear();
    }
}

#[derive(Clone, Copy)]
enum Token {
    E,
    Es,
    Ee,
}

const NK_MESSAGES: &[&[Token]] = &[&[Token::E, Token::Es], &[Token::E, Token::Ee]];

/// Conforming `Noise_NK_25519_ChaChaPoly_SHA256` handshake state machine.
pub struct NoiseHandshake {
    symmetric: SymmetricState,
    initiator: bool,
    local_static: Option<NoiseKeyPair>,
    ephemeral: Option<NoiseKeyPair>,
    remote_static: Option<[u8; DH_BYTES]>,
    remote_ephemeral: Option<[u8; DH_BYTES]>,
    message_index: usize,
    finished: bool,
}

impl core::fmt::Debug for NoiseHandshake {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NoiseHandshake")
            .field("symmetric", &self.symmetric)
            .field("initiator", &self.initiator)
            .field("has_local_static", &self.local_static.is_some())
            .field("has_ephemeral", &self.ephemeral.is_some())
            .field("message_index", &self.message_index)
            .field("finished", &self.finished)
            .finish()
    }
}

impl Drop for NoiseHandshake {
    fn drop(&mut self) {
        self.local_static = None;
        self.ephemeral = None;
    }
}

impl NoiseHandshake {
    /// Creates an initiator handshake state bound to `remote_static` and `prologue`.
    pub fn new_initiator(
        remote_static: [u8; DH_BYTES],
        prologue: &[u8],
        ephemeral: NoiseKeyPair,
    ) -> Self {
        let mut symmetric = SymmetricState::new(NOISE_NK_PROTOCOL_NAME);
        symmetric.mix_hash(prologue);
        // Pre-message `<- s`: responder's static public key.
        symmetric.mix_hash(&remote_static);
        Self {
            symmetric,
            initiator: true,
            local_static: None,
            ephemeral: Some(ephemeral),
            remote_static: Some(remote_static),
            remote_ephemeral: None,
            message_index: 0,
            finished: false,
        }
    }

    /// Creates a responder handshake state bound to `local_static` and `prologue`.
    pub fn new_responder(
        local_static: NoiseKeyPair,
        prologue: &[u8],
        ephemeral: NoiseKeyPair,
    ) -> Self {
        let mut symmetric = SymmetricState::new(NOISE_NK_PROTOCOL_NAME);
        symmetric.mix_hash(prologue);
        // Pre-message `<- s`: responder's static public key.
        symmetric.mix_hash(local_static.public_key());
        Self {
            symmetric,
            initiator: false,
            local_static: Some(local_static),
            ephemeral: Some(ephemeral),
            remote_static: None,
            remote_ephemeral: None,
            message_index: 0,
            finished: false,
        }
    }

    /// Builds the next handshake message this side is due to write.
    pub fn write_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let tokens = self.next_tokens(self.initiator)?;
        let mut message = Vec::new();
        for token in tokens {
            match token {
                Token::E => {
                    let eph = self.ephemeral.as_ref().ok_or_else(|| {
                        CryptoError::new(
                            CryptoErrorCode::InvalidDhPublicKey,
                            "missing ephemeral key",
                        )
                    })?;
                    message.extend_from_slice(eph.public_key());
                    self.symmetric.mix_hash(eph.public_key());
                }
                Token::Es => {
                    mix_dh_es(
                        &mut self.symmetric,
                        self.initiator,
                        self.ephemeral.as_ref(),
                        self.local_static.as_ref(),
                        self.remote_static.as_ref(),
                        self.remote_ephemeral.as_ref(),
                    )?;
                }
                Token::Ee => {
                    mix_dh(
                        &mut self.symmetric,
                        self.ephemeral.as_ref(),
                        self.remote_ephemeral.as_ref(),
                    )?;
                }
            }
        }
        let ciphertext = self.symmetric.encrypt_and_hash(payload)?;
        message.extend_from_slice(&ciphertext);
        if message.len() > NOISE_MAX_MESSAGE_BYTES {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeMessageTooLarge,
                "handshake message too large",
            ));
        }
        self.message_index += 1;
        Ok(message)
    }

    /// Consumes the next handshake message this side is due to read and returns its payload.
    pub fn read_message(&mut self, message: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if message.len() > NOISE_MAX_MESSAGE_BYTES {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeMessageTooLarge,
                "handshake message too large",
            ));
        }
        let tokens = self.next_tokens(!self.initiator)?;
        let mut offset = 0usize;
        for token in tokens {
            match token {
                Token::E => {
                    if message.len() < offset + DH_BYTES {
                        return Err(CryptoError::new(
                            CryptoErrorCode::HandshakeMessageTruncated,
                            "handshake message truncated",
                        ));
                    }
                    let mut re = [0u8; DH_BYTES];
                    re.copy_from_slice(&message[offset..offset + DH_BYTES]);
                    offset += DH_BYTES;
                    self.symmetric.mix_hash(&re);
                    self.remote_ephemeral = Some(re);
                }
                Token::Es => {
                    mix_dh_es(
                        &mut self.symmetric,
                        self.initiator,
                        self.ephemeral.as_ref(),
                        self.local_static.as_ref(),
                        self.remote_static.as_ref(),
                        self.remote_ephemeral.as_ref(),
                    )?;
                }
                Token::Ee => {
                    mix_dh(
                        &mut self.symmetric,
                        self.ephemeral.as_ref(),
                        self.remote_ephemeral.as_ref(),
                    )?;
                }
            }
        }
        let payload = self.symmetric.decrypt_and_hash(&message[offset..])?;
        self.message_index += 1;
        Ok(payload)
    }

    /// Returns `true` once both NK handshake messages have been processed.
    pub fn is_complete(&self) -> bool {
        self.message_index >= NK_MESSAGES.len()
    }

    /// Returns the current handshake transcript hash `h`.
    pub fn handshake_hash(&self) -> [u8; DH_BYTES] {
        self.symmetric.handshake_hash()
    }

    /// Derives transport cipher states oriented for this side and clears handshake secrets.
    ///
    /// Initiator receives `(send: c1, receive: c2)`; responder receives `(send: c2, receive: c1)`.
    pub fn split(&mut self) -> Result<TransportKeys, CryptoError> {
        if !self.is_complete() {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeIncomplete,
                "handshake incomplete",
            ));
        }
        if self.finished {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeAlreadySplit,
                "handshake already split",
            ));
        }
        self.finished = true;
        let (c1, c2) = self.symmetric.split();
        self.ephemeral = None;
        self.local_static = None;
        if self.initiator {
            Ok(TransportKeys {
                send: c1,
                receive: c2,
            })
        } else {
            Ok(TransportKeys {
                send: c2,
                receive: c1,
            })
        }
    }

    fn next_tokens(
        &self,
        expected_writer_is_initiator: bool,
    ) -> Result<&'static [Token], CryptoError> {
        if self.is_complete() || self.finished {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeComplete,
                "handshake complete",
            ));
        }
        let writer_is_initiator = self.message_index.is_multiple_of(2);
        if writer_is_initiator != expected_writer_is_initiator {
            return Err(CryptoError::new(
                CryptoErrorCode::HandshakeOutOfTurn,
                "handshake message out of turn",
            ));
        }
        Ok(NK_MESSAGES[self.message_index])
    }
}

fn mix_dh_es(
    symmetric: &mut SymmetricState,
    initiator: bool,
    ephemeral: Option<&NoiseKeyPair>,
    local_static: Option<&NoiseKeyPair>,
    remote_static: Option<&[u8; DH_BYTES]>,
    remote_ephemeral: Option<&[u8; DH_BYTES]>,
) -> Result<(), CryptoError> {
    if initiator {
        mix_dh(symmetric, ephemeral, remote_static)
    } else {
        mix_dh(symmetric, local_static, remote_ephemeral)
    }
}

fn mix_dh(
    symmetric: &mut SymmetricState,
    local: Option<&NoiseKeyPair>,
    remote: Option<&[u8; DH_BYTES]>,
) -> Result<(), CryptoError> {
    let local = local
        .ok_or_else(|| CryptoError::new(CryptoErrorCode::InvalidDhPublicKey, "missing DH key"))?;
    let remote = remote
        .ok_or_else(|| CryptoError::new(CryptoErrorCode::InvalidDhPublicKey, "missing DH key"))?;
    let secret = StaticSecret::from(*local.secret_key);
    let shared = Zeroizing::new(secret.diffie_hellman(&PublicKey::from(*remote)).to_bytes());
    if is_all_zero(&shared) {
        return Err(CryptoError::new(
            CryptoErrorCode::InvalidDhPublicKey,
            "invalid DH public key",
        ));
    }
    symmetric.mix_key(shared.as_ref());
    Ok(())
}

fn is_all_zero(bytes: &[u8; DH_BYTES]) -> bool {
    let mut acc = 0u8;
    for &byte in bytes {
        acc |= byte;
    }
    acc == 0
}
