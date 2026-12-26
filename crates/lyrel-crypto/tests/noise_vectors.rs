use lyrel_crypto::error::CryptoErrorCode;
use lyrel_crypto::noise::{CipherState, DH_BYTES, MAX_NONCE, NoiseHandshake, NoiseKeyPair};
use serde::Deserialize;

#[derive(Deserialize)]
struct VectorFile {
    vectors: Vec<Vector>,
}

#[derive(Deserialize)]
struct Vector {
    name: String,
    init_prologue: String,
    init_ephemeral: String,
    init_remote_static: String,
    resp_prologue: String,
    resp_static: String,
    resp_ephemeral: String,
    messages: Vec<VectorMessage>,
    handshake_hash: Option<String>,
}

#[derive(Deserialize)]
struct VectorMessage {
    payload: String,
    ciphertext: String,
}

fn from_hex(s: &str) -> Vec<u8> {
    assert!(s.len() % 2 == 0, "hex string must have even length");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("valid hex byte"))
        .collect()
}

fn from_hex_32(s: &str) -> [u8; DH_BYTES] {
    from_hex(s)
        .try_into()
        .expect("hex value must decode to 32 bytes")
}

#[test]
fn official_noise_nk_vectors_pass_all_messages_and_hash() {
    let raw = include_str!("fixtures/nk-25519-chachapoly-sha256.json");
    let file: VectorFile = serde_json::from_str(raw).expect("valid vector JSON");
    assert_eq!(file.vectors.len(), 2);

    for vector in file.vectors {
        assert_eq!(vector.name, "Noise_NK_25519_ChaChaPoly_SHA256");
        assert_eq!(vector.messages.len(), 6);

        let init_prologue = from_hex(&vector.init_prologue);
        let resp_prologue = from_hex(&vector.resp_prologue);
        let init_ephemeral = NoiseKeyPair::from_secret_bytes(from_hex_32(&vector.init_ephemeral));
        let resp_static = NoiseKeyPair::from_secret_bytes(from_hex_32(&vector.resp_static));
        let resp_ephemeral = NoiseKeyPair::from_secret_bytes(from_hex_32(&vector.resp_ephemeral));
        let init_remote_static = from_hex_32(&vector.init_remote_static);
        assert_eq!(resp_static.public_key(), &init_remote_static);

        let mut initiator =
            NoiseHandshake::new_initiator(init_remote_static, &init_prologue, init_ephemeral);
        let mut responder =
            NoiseHandshake::new_responder(resp_static, &resp_prologue, resp_ephemeral);

        // Handshake message 0: initiator -> responder
        let p0 = from_hex(&vector.messages[0].payload);
        let ct0 = from_hex(&vector.messages[0].ciphertext);
        let wire0 = initiator.write_message(&p0).expect("write msg0");
        assert_eq!(wire0, ct0);
        let got0 = responder.read_message(&wire0).expect("read msg0");
        assert_eq!(got0, p0);

        // Handshake message 1: responder -> initiator
        let p1 = from_hex(&vector.messages[1].payload);
        let ct1 = from_hex(&vector.messages[1].ciphertext);
        let wire1 = responder.write_message(&p1).expect("write msg1");
        assert_eq!(wire1, ct1);
        let got1 = initiator.read_message(&wire1).expect("read msg1");
        assert_eq!(got1, p1);

        assert!(initiator.is_complete());
        assert!(responder.is_complete());
        assert_eq!(initiator.handshake_hash(), responder.handshake_hash());
        if let Some(expected_hash) = vector.handshake_hash {
            assert_eq!(
                initiator.handshake_hash().as_slice(),
                from_hex(&expected_hash).as_slice()
            );
        }

        let mut init_keys = initiator.split().expect("initiator split");
        let mut resp_keys = responder.split().expect("responder split");

        // Second split must fail.
        assert_eq!(
            initiator.split().unwrap_err().code(),
            CryptoErrorCode::HandshakeAlreadySplit
        );

        // Transport messages 2..6 alternate initiator -> responder, responder -> initiator.
        for (idx, msg) in vector.messages.iter().enumerate().skip(2) {
            let payload = from_hex(&msg.payload);
            let expected_ct = from_hex(&msg.ciphertext);
            let (sender, receiver) = if idx % 2 == 0 {
                (&mut init_keys.send, &mut resp_keys.receive)
            } else {
                (&mut resp_keys.send, &mut init_keys.receive)
            };
            let wire = sender.encrypt_with_ad(&[], &payload).expect("encrypt");
            assert_eq!(wire, expected_ct, "transport message {idx} ciphertext");
            let plain = receiver.decrypt_with_ad(&[], &wire).expect("decrypt");
            assert_eq!(plain, payload, "transport message {idx} plaintext");
        }
    }
}

#[test]
fn rejects_all_zero_dh_shared_secret() {
    let low_order_point = [0u8; DH_BYTES];
    let eph = NoiseKeyPair::from_secret_bytes([0x42; DH_BYTES]);
    let mut initiator = NoiseHandshake::new_initiator(low_order_point, b"paseo-relay-e2ee/1", eph);
    let err = initiator.write_message(&[0x01, 0x01]).unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::InvalidDhPublicKey);

    let resp_static = NoiseKeyPair::from_secret_bytes([0x11; DH_BYTES]);
    let resp_eph = NoiseKeyPair::from_secret_bytes([0x22; DH_BYTES]);
    let mut responder = NoiseHandshake::new_responder(resp_static, b"paseo-relay-e2ee/1", resp_eph);
    let mut forged = vec![0u8; DH_BYTES];
    forged.extend_from_slice(&[0u8; 18]);
    let err = responder.read_message(&forged).unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::InvalidDhPublicKey);
}

#[test]
fn cipher_state_nonce_semantics_and_exhaustion() {
    let key = [0xAB; 32];
    let mut sender = CipherState::new_empty();
    let mut receiver = CipherState::new_empty();
    sender.initialize_key(Some(key), 0);
    receiver.initialize_key(Some(key), 0);

    let ct0 = sender.encrypt_with_ad(b"ad", b"hello").expect("encrypt 0");
    assert_eq!(sender.nonce(), 1);
    assert_eq!(receiver.nonce(), 0);

    // Tampered ciphertext fails and MUST NOT advance receiver nonce.
    let mut tampered = ct0.clone();
    tampered[0] ^= 0x01;
    assert_eq!(
        receiver
            .decrypt_with_ad(b"ad", &tampered)
            .unwrap_err()
            .code(),
        CryptoErrorCode::AuthenticationFailed
    );
    assert_eq!(receiver.nonce(), 0);

    // Original message still decrypts cleanly at nonce 0.
    let pt0 = receiver.decrypt_with_ad(b"ad", &ct0).expect("decrypt 0");
    assert_eq!(pt0, b"hello");
    assert_eq!(receiver.nonce(), 1);

    // Replay of nonce 0 ciphertext fails and does not advance receiver nonce.
    assert_eq!(
        receiver.decrypt_with_ad(b"ad", &ct0).unwrap_err().code(),
        CryptoErrorCode::AuthenticationFailed
    );
    assert_eq!(receiver.nonce(), 1);

    // Reaching MAX_NONCE refuses to encrypt or decrypt.
    sender.initialize_key(Some(key), MAX_NONCE);
    assert_eq!(
        sender.encrypt_with_ad(b"", b"x").unwrap_err().code(),
        CryptoErrorCode::NonceExhausted
    );
    receiver.initialize_key(Some(key), MAX_NONCE);
    assert_eq!(
        receiver.decrypt_with_ad(b"", &ct0).unwrap_err().code(),
        CryptoErrorCode::NonceExhausted
    );
}

#[test]
fn debug_output_redacts_all_secrets_and_clear_exhausts_state() {
    let secret = [0xDE; 32];
    let kp = NoiseKeyPair::from_secret_bytes(secret);
    let dbg_kp = format!("{kp:?}");
    assert!(!dbg_kp.contains("222, 222"));
    assert!(dbg_kp.contains("redacted"));

    let mut cs = CipherState::new_empty();
    cs.initialize_key(Some(secret), 0);
    let dbg_cs = format!("{cs:?}");
    assert!(!dbg_cs.contains("222, 222"));
    assert!(dbg_cs.contains("redacted"));

    cs.clear();
    assert!(!cs.has_key());
    assert_eq!(cs.nonce(), MAX_NONCE);
}
