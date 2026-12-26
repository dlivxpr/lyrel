//! Pure Rust, `wasm32`-clean end-to-end encryption, protected record framing,
//! and Ed25519 device authentication primitives compatible with Paseo `v0.22.4`.
//!
//! Security boundaries enforced by this crate:
//! - Only `Noise_NK_25519_ChaChaPoly_SHA256` (rev 34, prologue `paseo-relay-e2ee/1`).
//! - Zero legacy NaCl `box` code and zero fallback to unprotected or legacy modes.
//! - Zero OS RNG, zero `tokio`, zero `nsh-core`, and zero OS I/O dependencies.
//! - All secret key material is redacted in `Debug` output and zeroized on drop/clear.

pub mod device_auth;
pub mod error;
pub mod noise;
pub mod protected_records;
pub mod secure_channel;

pub use error::{CryptoError, CryptoErrorCode};
