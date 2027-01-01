use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use lyrel_crypto::device_auth::{
    DEVICE_AUTH_TRANSCRIPT_PREFIX, build_device_auth_transcript, ed25519_public_key_b64,
    sign_device_auth, verify_device_auth,
};
use lyrel_crypto::error::CryptoErrorCode;
use lyrel_crypto::noise::{CipherState, DH_BYTES, MAX_NONCE, NoiseHandshake, NoiseKeyPair};
use lyrel_crypto::protected_records::{
    CHUNK_OVERHEAD_BYTES, FrameKind, HEADER_BYTES, LENGTH_PREFIX_BYTES, MAX_CHUNK_DATA_BYTES,
    MAX_FRAME_BYTES, NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES, chunk_count,
    decode_protected_record, decode_protected_record_with_limit, encode_protected_record,
    protected_record_byte_length,
};
use lyrel_crypto::secure_channel::{
    ClientHandshake, DaemonHandshake, DecodedApplicationFrame, NOISE_PROLOGUE, NegotiatedParams,
    PARAM_FLAG_BINARY_CIPHERTEXT, PARAMS_VERSION, PROTECTED_ENVELOPE_VERSION,
    REHANDSHAKE_MISMATCH_CLOSE_REASON, REHANDSHAKE_REJECTION_CODE, RetryOutcome, decode_params,
    encode_params, outbound_wire_byte_length,
};
use serde::Deserialize;
use serde_json::{Value, json};

fn from_hex(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 2, 0);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn from_hex_32(s: &str) -> [u8; DH_BYTES] {
    from_hex(s).try_into().unwrap()
}

fn keyed_pair() -> (CipherState, CipherState) {
    let mut s = CipherState::new_empty();
    let mut r = CipherState::new_empty();
    s.initialize_key(Some([0x33; 32]), 0);
    r.initialize_key(Some([0x33; 32]), 0);
    (s, r)
}

fn make_keys() -> (NoiseKeyPair, NoiseKeyPair, NoiseKeyPair) {
    (
        NoiseKeyPair::from_secret_bytes([0x10; 32]),
        NoiseKeyPair::from_secret_bytes([0x20; 32]),
        NoiseKeyPair::from_secret_bytes([0x30; 32]),
    )
}

fn wrap_chunk(sender: &mut CipherState, plain: &[u8]) -> Vec<u8> {
    let ct = sender.encrypt_with_ad(&[], plain).unwrap();
    let mut wire = Vec::with_capacity(2 + ct.len());
    wire.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    wire.extend_from_slice(&ct);
    wire
}

#[test]
fn device_auth_transcript_round_trip_and_tamper_rejection() {
    assert_eq!(DEVICE_AUTH_TRANSCRIPT_PREFIX, "paseo-device-auth/1");
    assert_eq!(
        build_device_auth_transcript("srv_1", "a2V5", "bm9uY2U="),
        b"paseo-device-auth/1\0srv_1\0a2V5\0bm9uY2U="
    );

    let seed = [0x55u8; 32];
    let pk = ed25519_public_key_b64(&seed);
    let sig = sign_device_auth(&seed, "srv_1", "a2V5", "bm9uY2U=");
    verify_device_auth(&pk, "srv_1", "a2V5", "bm9uY2U=", &sig).unwrap();

    let mut bad_sig = STANDARD.decode(&sig).unwrap();
    bad_sig[0] ^= 0x01;
    let other_pk = ed25519_public_key_b64(&[0x66u8; 32]);
    for (p, srv, k, n, s, expected) in [
        (&pk, "srv_2", "a2V5", "bm9uY2U=", &sig, CryptoErrorCode::InvalidSignature),
        (&pk, "srv_1", "other", "bm9uY2U=", &sig, CryptoErrorCode::InvalidSignature),
        (&pk, "srv_1", "a2V5", "other", &sig, CryptoErrorCode::InvalidSignature),
        (&other_pk, "srv_1", "a2V5", "bm9uY2U=", &sig, CryptoErrorCode::InvalidSignature),
        (&pk, "srv_1", "a2V5", "bm9uY2U=", &STANDARD.encode(bad_sig), CryptoErrorCode::InvalidSignature),
        (&"AAAA".to_owned(), "srv_1", "a2V5", "bm9uY2U=", &sig, CryptoErrorCode::InvalidPublicKey),
        (&pk, "srv_1", "a2V5", "bm9uY2U=", &"AAAA".to_owned(), CryptoErrorCode::InvalidSignature),
    ] {
        assert_eq!(verify_device_auth(p, srv, k, n, s).unwrap_err().code(), expected);
    }
}

#[test]
fn official_noise_nk_vectors_dh_rejection_nonce_and_redaction() {
    #[derive(Deserialize)]
    struct File { vectors: Vec<VecEntry> }
    #[derive(Deserialize)]
    struct VecEntry {
        name: String,
        init_prologue: String,
        init_ephemeral: String,
        init_remote_static: String,
        resp_prologue: String,
        resp_static: String,
        resp_ephemeral: String,
        messages: Vec<Msg>,
        handshake_hash: Option<String>,
    }
    #[derive(Deserialize)]
    struct Msg { payload: String, ciphertext: String }

    let file: File = serde_json::from_str(include_str!("fixtures/nk-25519-chachapoly-sha256.json")).unwrap();
    assert_eq!(file.vectors.len(), 2);
    for v in file.vectors {
        assert_eq!(v.name, "Noise_NK_25519_ChaChaPoly_SHA256");
        assert_eq!(v.messages.len(), 6);
        let rs = NoiseKeyPair::from_secret_bytes(from_hex_32(&v.resp_static));
        let irs = from_hex_32(&v.init_remote_static);
        assert_eq!(rs.public_key(), &irs);
        let mut init = NoiseHandshake::new_initiator(irs, &from_hex(&v.init_prologue), NoiseKeyPair::from_secret_bytes(from_hex_32(&v.init_ephemeral)));
        let mut resp = NoiseHandshake::new_responder(rs, &from_hex(&v.resp_prologue), NoiseKeyPair::from_secret_bytes(from_hex_32(&v.resp_ephemeral)));

        let w0 = init.write_message(&from_hex(&v.messages[0].payload)).unwrap();
        assert_eq!(w0, from_hex(&v.messages[0].ciphertext));
        assert_eq!(resp.read_message(&w0).unwrap(), from_hex(&v.messages[0].payload));
        let w1 = resp.write_message(&from_hex(&v.messages[1].payload)).unwrap();
        assert_eq!(w1, from_hex(&v.messages[1].ciphertext));
        assert_eq!(init.read_message(&w1).unwrap(), from_hex(&v.messages[1].payload));
        assert!(init.is_complete() && resp.is_complete());
        assert_eq!(init.handshake_hash(), resp.handshake_hash());
        if let Some(hh) = v.handshake_hash {
            assert_eq!(init.handshake_hash().as_slice(), from_hex(&hh).as_slice());
        }
        let mut ik = init.split().unwrap();
        let mut rk = resp.split().unwrap();
        assert_eq!(init.split().unwrap_err().code(), CryptoErrorCode::HandshakeAlreadySplit);
        for (i, m) in v.messages.iter().enumerate().skip(2) {
            let (p, ct) = (from_hex(&m.payload), from_hex(&m.ciphertext));
            let (tx, rx) = if i % 2 == 0 { (&mut ik.send, &mut rk.receive) } else { (&mut rk.send, &mut ik.receive) };
            let wire = tx.encrypt_with_ad(&[], &p).unwrap();
            assert_eq!(wire, ct);
            assert_eq!(rx.decrypt_with_ad(&[], &wire).unwrap(), p);
        }
    }

    // All-zero low-order DH public key rejection.
    let mut i_zero = NoiseHandshake::new_initiator([0u8; DH_BYTES], b"paseo-relay-e2ee/1", NoiseKeyPair::from_secret_bytes([0x42; DH_BYTES]));
    assert_eq!(i_zero.write_message(&[1, 1]).unwrap_err().code(), CryptoErrorCode::InvalidDhPublicKey);
    let mut r_zero = NoiseHandshake::new_responder(NoiseKeyPair::from_secret_bytes([0x11; DH_BYTES]), b"paseo-relay-e2ee/1", NoiseKeyPair::from_secret_bytes([0x22; DH_BYTES]));
    assert_eq!(r_zero.read_message(&[0u8; DH_BYTES + 18]).unwrap_err().code(), CryptoErrorCode::InvalidDhPublicKey);

    // Nonce semantics, replay, exhaustion, redaction, and clear().
    let key = [0xAB; 32];
    let (mut s, mut r) = (CipherState::new_empty(), CipherState::new_empty());
    s.initialize_key(Some(key), 0);
    r.initialize_key(Some(key), 0);
    let ct0 = s.encrypt_with_ad(b"ad", b"hello").unwrap();
    let mut bad = ct0.clone();
    bad[0] ^= 1;
    assert_eq!(r.decrypt_with_ad(b"ad", &bad).unwrap_err().code(), CryptoErrorCode::AuthenticationFailed);
    assert_eq!(r.nonce(), 0);
    assert_eq!(r.decrypt_with_ad(b"ad", &ct0).unwrap(), b"hello");
    assert_eq!(r.nonce(), 1);
    assert_eq!(r.decrypt_with_ad(b"ad", &ct0).unwrap_err().code(), CryptoErrorCode::AuthenticationFailed);
    assert_eq!(r.nonce(), 1);
    s.initialize_key(Some(key), MAX_NONCE);
    assert_eq!(s.encrypt_with_ad(b"", b"x").unwrap_err().code(), CryptoErrorCode::NonceExhausted);
    r.initialize_key(Some(key), MAX_NONCE);
    assert_eq!(r.decrypt_with_ad(b"", &ct0).unwrap_err().code(), CryptoErrorCode::NonceExhausted);

    let secret = [0xDE; 32];
    let kp_dbg = format!("{:?}", NoiseKeyPair::from_secret_bytes(secret));
    assert!(!kp_dbg.contains("222, 222") && kp_dbg.contains("redacted"));
    let mut cs = CipherState::new_empty();
    cs.initialize_key(Some(secret), 0);
    let cs_dbg = format!("{cs:?}");
    assert!(!cs_dbg.contains("222, 222") && cs_dbg.contains("redacted"));
    cs.clear();
    assert!(!cs.has_key() && cs.nonce() == MAX_NONCE);
}

#[test]
fn protected_records_constants_round_trips_anti_oom_and_rejections() {
    assert_eq!((NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES, HEADER_BYTES, LENGTH_PREFIX_BYTES, MAX_CHUNK_DATA_BYTES, CHUNK_OVERHEAD_BYTES, MAX_FRAME_BYTES),
        (65_535, 16, 6, 2, 65_513, 24, 0xffff_ffff));
    assert_eq!((chunk_count(0), chunk_count(1), chunk_count(65_513), chunk_count(65_514)), (1, 1, 1, 2));
    assert_eq!((protected_record_byte_length(0).unwrap(), protected_record_byte_length(65_513).unwrap(), protected_record_byte_length(65_514).unwrap()), (24, 65_537, 65_562));
    assert_eq!(protected_record_byte_length(u64::from(MAX_FRAME_BYTES) + 1).unwrap_err().code(), CryptoErrorCode::FrameTooLarge);

    let (mut s, mut r) = keyed_pair();
    for (kind, payload) in [
        (FrameKind::Text, vec![]),
        (FrameKind::Text, b"hello protected".to_vec()),
        (FrameKind::Binary, vec![0xA5; MAX_CHUNK_DATA_BYTES]),
        (FrameKind::Binary, vec![0x5A; MAX_CHUNK_DATA_BYTES + 1]),
        (FrameKind::Binary, vec![0x7E; MAX_CHUNK_DATA_BYTES * 2 + 17]),
    ] {
        let wire = encode_protected_record(kind, &payload, &mut s).unwrap();
        assert_eq!(wire.len() as u64, protected_record_byte_length(payload.len() as u64).unwrap());
        let decoded = decode_protected_record(&wire, &mut r).unwrap();
        assert_eq!((decoded.kind, decoded.data), (kind, payload));
    }
    assert_eq!(s.nonce(), r.nonce());

    // Anti-OOM claimed 2 GiB + configurable limit.
    let (mut s, mut r) = keyed_pair();
    let mut forged = vec![FrameKind::Binary as u8, 0x03];
    forged.extend_from_slice(&(2u32 * 1024 * 1024 * 1024).to_be_bytes());
    let wire = wrap_chunk(&mut s, &forged);
    assert_eq!(decode_protected_record(&wire, &mut r).unwrap_err().code(), CryptoErrorCode::RecordLengthMismatch);
    let (mut s2, mut r2) = keyed_pair();
    let wire2 = encode_protected_record(FrameKind::Binary, &[0x11; 1024], &mut s2).unwrap();
    assert_eq!(decode_protected_record_with_limit(&wire2, &mut r2, 512).unwrap_err().code(), CryptoErrorCode::FrameTooLarge);

    // Empty, truncated, tampered, reserved flag, missing FIRST, invalid frame kind.
    let (mut s, mut r) = keyed_pair();
    assert_eq!(decode_protected_record(&[], &mut r).unwrap_err().code(), CryptoErrorCode::EmptyRecord);
    let valid = encode_protected_record(FrameKind::Text, b"abc", &mut s).unwrap();
    assert_eq!(decode_protected_record(&valid[..valid.len() - 1], &mut r).unwrap_err().code(), CryptoErrorCode::RecordTruncated);
    let mut tampered = valid;
    *tampered.last_mut().unwrap() ^= 0x80;
    let n = r.nonce();
    assert_eq!(decode_protected_record(&tampered, &mut r).unwrap_err().code(), CryptoErrorCode::AuthenticationFailed);
    assert_eq!(r.nonce(), n);
    for (plain, expected) in [
        ([0x00, 0x07, 0, 0, 0, 0], CryptoErrorCode::ReservedChunkFlagSet),
        ([0x00, 0x02, 0, 0, 0, 0], CryptoErrorCode::MissingFirstFlag),
        ([0x02, 0x03, 0, 0, 0, 0], CryptoErrorCode::InvalidFrameKind),
    ] {
        let (mut sx, mut rx) = keyed_pair();
        let w = wrap_chunk(&mut sx, &plain);
        assert_eq!(decode_protected_record(&w, &mut rx).unwrap_err().code(), expected);
    }
}

#[test]
fn secure_channel_params_round_trip_downgrade_retry_and_legacy_rejection() {
    for bin in [true, false] {
        let enc = encode_params(NegotiatedParams { binary_ciphertext: bin });
        assert_eq!(enc, [PARAMS_VERSION, if bin { PARAM_FLAG_BINARY_CIPHERTEXT } else { 0 }]);
        assert_eq!(decode_params(&enc).unwrap().binary_ciphertext, bin);
    }
    assert_eq!(decode_params(&[1]).unwrap_err().code(), CryptoErrorCode::InvalidParamsPayload);
    assert_eq!(decode_params(&[1, 1, 0]).unwrap_err().code(), CryptoErrorCode::InvalidParamsPayload);
    assert_eq!(decode_params(&[2, 0]).unwrap_err().code(), CryptoErrorCode::UnsupportedParamsVersion);
    for f in [0x02u8, 0x04, 0x08, 0x80, 0xfe, 0xff] {
        assert_eq!(decode_params(&[1, f]).unwrap_err().code(), CryptoErrorCode::ReservedParamFlagSet);
    }

    let (ds, ce, de) = make_keys();
    let (chs, hello) = ClientHandshake::start(*ds.public_key(), ce.clone(), NegotiatedParams { binary_ciphertext: true }).unwrap();
    let hv: Value = serde_json::from_str(&hello).unwrap();
    assert!(hv["type"] == "e2ee_hello" && hv["protected"]["v"] == PROTECTED_ENVELOPE_VERSION && hv.get("key").is_none());
    let (mut dch, ready) = DaemonHandshake::accept_hello(ds.clone(), de.clone(), &hello).unwrap();
    let mut cch = chs.accept_ready(&ready).unwrap();
    assert!(cch.is_open() && dch.is_open() && cch.params().binary_ciphertext && dch.params().binary_ciphertext);
    let wt = cch.encrypt_text("ping from lyrel").unwrap();
    assert_eq!(dch.decrypt_frame(&wt).unwrap(), DecodedApplicationFrame::Text("ping from lyrel".into()));
    let wb = dch.encrypt_binary(&[1, 2, 3, 4]).unwrap();
    assert_eq!(cch.decrypt_frame(&wb).unwrap(), DecodedApplicationFrame::Binary(vec![1, 2, 3, 4]));
    assert_eq!((outbound_wire_byte_length(10, true).unwrap(), outbound_wire_byte_length(10, false).unwrap()), (34, 48));
    assert!(format!("{cch:?}").contains("redacted") && format!("{dch:?}").contains("redacted"));

    // Retry cache & 1008 mismatch rejection.
    assert_eq!(dch.handle_rehandshake_hello(&hello).unwrap(), RetryOutcome::ResendReady(ready));
    assert_eq!((dch.send_nonce(), dch.receive_nonce()), (1, 1));
    assert_eq!(cch.handle_rehandshake_hello(&hello).unwrap(), RetryOutcome::Ignore);
    let (_, other_hello) = ClientHandshake::start(*ds.public_key(), NoiseKeyPair::from_secret_bytes([0x99; 32]), NegotiatedParams { binary_ciphertext: true }).unwrap();
    let err = dch.handle_rehandshake_hello(&other_hello).unwrap_err();
    assert_eq!((err.code(), err.ws_close_code(), err.message()), (CryptoErrorCode::RehandshakeTranscriptMismatch, REHANDSHAKE_REJECTION_CODE, REHANDSHAKE_MISMATCH_CLOSE_REASON));
    assert!(!dch.is_open());

    // Ignore unauthenticated outer capabilities + reject offer expansion.
    let (chs2, h2) = ClientHandshake::start(*ds.public_key(), ce.clone(), NegotiatedParams { binary_ciphertext: false }).unwrap();
    let mut th: Value = serde_json::from_str(&h2).unwrap();
    th["capabilities"] = json!({ "binaryCiphertext": true });
    let (dch2, r2) = DaemonHandshake::accept_hello(ds.clone(), de.clone(), &th.to_string()).unwrap();
    assert!(!dch2.params().binary_ciphertext);
    let mut tr: Value = serde_json::from_str(&r2).unwrap();
    tr["capabilities"] = json!({ "binaryCiphertext": true });
    assert!(!chs2.accept_ready(&tr.to_string()).unwrap().params().binary_ciphertext);

    let (chs3, h3) = ClientHandshake::start(*ds.public_key(), NoiseKeyPair::from_secret_bytes([0x21; 32]), NegotiatedParams { binary_ciphertext: false }).unwrap();
    let msg1 = STANDARD.decode(serde_json::from_str::<Value>(&h3).unwrap()["protected"]["message"].as_str().unwrap()).unwrap();
    let mut evil = NoiseHandshake::new_responder(ds.clone(), NOISE_PROLOGUE, de.clone());
    let _ = decode_params(&evil.read_message(&msg1).unwrap()).unwrap();
    let em2 = evil.write_message(&encode_params(NegotiatedParams { binary_ciphertext: true })).unwrap();
    let evil_ready = json!({ "type": "e2ee_ready", "protected": { "v": 1, "message": STANDARD.encode(em2) } }).to_string();
    assert_eq!(chs3.accept_ready(&evil_ready).unwrap_err().code(), CryptoErrorCode::UnofferedParameter);

    // Legacy envelope rejection.
    let leg_h = json!({ "type": "e2ee_hello", "key": STANDARD.encode([0x44u8; 32]), "capabilities": { "binaryCiphertext": true } }).to_string();
    let err_h = DaemonHandshake::accept_hello(ds.clone(), de, &leg_h).unwrap_err();
    assert_eq!((err_h.code(), err_h.ws_close_code()), (CryptoErrorCode::ProtectedModeRequired, 1008));
    let (chs4, _) = ClientHandshake::start(*ds.public_key(), ce, NegotiatedParams { binary_ciphertext: true }).unwrap();
    let leg_r = json!({ "type": "e2ee_ready", "capabilities": { "binaryCiphertext": true } }).to_string();
    let err_r = chs4.accept_ready(&leg_r).unwrap_err();
    assert_eq!((err_r.code(), err_r.ws_close_code()), (CryptoErrorCode::ProtectedModeRequired, 1008));
}
