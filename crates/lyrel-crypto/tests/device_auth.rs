use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::{
    DEVICE_AUTH_TRANSCRIPT_PREFIX, build_device_auth_transcript, ed25519_public_key_b64,
    sign_device_auth, verify_device_auth,
};
use lyrel_crypto::error::CryptoErrorCode;

#[test]
fn transcript_matches_paseo_reference_exact_bytes() {
    // Matches paseo/packages/protocol/src/device-auth-transcript.test.ts
    assert_eq!(DEVICE_AUTH_TRANSCRIPT_PREFIX, "paseo-device-auth/1");
    let transcript = build_device_auth_transcript("srv_1", "a2V5", "bm9uY2U=");
    assert_eq!(transcript, b"paseo-device-auth/1\0srv_1\0a2V5\0bm9uY2U=");
}

#[test]
fn ed25519_device_auth_round_trip_and_tamper_rejection() {
    let seed = [0x55u8; 32];
    let pub_b64 = ed25519_public_key_b64(&seed);
    let sig_b64 = sign_device_auth(&seed, "srv_1", "a2V5", "bm9uY2U=");

    // Valid signature verifies cleanly.
    verify_device_auth(&pub_b64, "srv_1", "a2V5", "bm9uY2U=", &sig_b64).expect("valid signature");

    // Field substitution must fail.
    assert_eq!(
        verify_device_auth(&pub_b64, "srv_2", "a2V5", "bm9uY2U=", &sig_b64)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );
    assert_eq!(
        verify_device_auth(&pub_b64, "srv_1", "other", "bm9uY2U=", &sig_b64)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );
    assert_eq!(
        verify_device_auth(&pub_b64, "srv_1", "a2V5", "other", &sig_b64)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );

    // Wrong key must fail.
    let other_pub = ed25519_public_key_b64(&[0x66u8; 32]);
    assert_eq!(
        verify_device_auth(&other_pub, "srv_1", "a2V5", "bm9uY2U=", &sig_b64)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );

    // Tampered signature byte must fail.
    let mut sig_bytes = STANDARD.decode(&sig_b64).unwrap();
    sig_bytes[0] ^= 0x01;
    let tampered_sig = STANDARD.encode(sig_bytes);
    assert_eq!(
        verify_device_auth(&pub_b64, "srv_1", "a2V5", "bm9uY2U=", &tampered_sig)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );

    // Malformed key/signature length must fail cleanly.
    assert_eq!(
        verify_device_auth("AAAA", "srv_1", "a2V5", "bm9uY2U=", &sig_b64)
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidPublicKey
    );
    assert_eq!(
        verify_device_auth(&pub_b64, "srv_1", "a2V5", "bm9uY2U=", "AAAA")
            .unwrap_err()
            .code(),
        CryptoErrorCode::InvalidSignature
    );
}
