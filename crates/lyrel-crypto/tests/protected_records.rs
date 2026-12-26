use lyrel_crypto::error::CryptoErrorCode;
use lyrel_crypto::noise::CipherState;
use lyrel_crypto::protected_records::{
    CHUNK_OVERHEAD_BYTES, FrameKind, HEADER_BYTES, LENGTH_PREFIX_BYTES, MAX_CHUNK_DATA_BYTES,
    MAX_FRAME_BYTES, NOISE_MAX_MESSAGE_BYTES, NOISE_TAG_BYTES, chunk_count,
    decode_protected_record, decode_protected_record_with_limit, encode_protected_record,
    protected_record_byte_length,
};

fn keyed_pair() -> (CipherState, CipherState) {
    let key = [0x33; 32];
    let mut s = CipherState::new_empty();
    let mut r = CipherState::new_empty();
    s.initialize_key(Some(key), 0);
    r.initialize_key(Some(key), 0);
    (s, r)
}

#[test]
fn protected_record_constants_match_spec() {
    assert_eq!(NOISE_MAX_MESSAGE_BYTES, 65_535);
    assert_eq!(NOISE_TAG_BYTES, 16);
    assert_eq!(HEADER_BYTES, 6);
    assert_eq!(LENGTH_PREFIX_BYTES, 2);
    assert_eq!(MAX_CHUNK_DATA_BYTES, 65_513);
    assert_eq!(CHUNK_OVERHEAD_BYTES, 24);
    assert_eq!(MAX_FRAME_BYTES, 0xffff_ffff);

    assert_eq!(chunk_count(0), 1);
    assert_eq!(chunk_count(1), 1);
    assert_eq!(chunk_count(65_513), 1);
    assert_eq!(chunk_count(65_514), 2);
    assert_eq!(protected_record_byte_length(0).unwrap(), 24);
    assert_eq!(protected_record_byte_length(65_513).unwrap(), 65_537);
    assert_eq!(protected_record_byte_length(65_514).unwrap(), 65_562);
    assert_eq!(
        protected_record_byte_length(u64::from(MAX_FRAME_BYTES) + 1)
            .unwrap_err()
            .code(),
        CryptoErrorCode::FrameTooLarge
    );
}

#[test]
fn empty_single_boundary_and_multi_chunk_round_trip() {
    let (mut sender, mut receiver) = keyed_pair();
    let cases = [
        (FrameKind::Text, vec![]),
        (FrameKind::Text, b"hello protected".to_vec()),
        (FrameKind::Binary, vec![0xA5; MAX_CHUNK_DATA_BYTES]),
        (FrameKind::Binary, vec![0x5A; MAX_CHUNK_DATA_BYTES + 1]),
        (FrameKind::Binary, vec![0x7E; MAX_CHUNK_DATA_BYTES * 2 + 17]),
    ];

    for (kind, payload) in cases {
        let wire = encode_protected_record(kind, &payload, &mut sender).expect("encode");
        assert_eq!(
            wire.len() as u64,
            protected_record_byte_length(payload.len() as u64).unwrap()
        );
        let decoded = decode_protected_record(&wire, &mut receiver).expect("decode");
        assert_eq!(decoded.kind, kind);
        assert_eq!(decoded.data, payload);
    }
    assert_eq!(sender.nonce(), receiver.nonce());
}

#[test]
fn anti_oom_rejects_oversized_claimed_length_and_limit_before_allocating() {
    let (mut sender, mut receiver) = keyed_pair();
    // Forge an authenticated chunk claiming totalLength = 2 GiB with a tiny wire record.
    let mut forged_plaintext = Vec::with_capacity(HEADER_BYTES);
    forged_plaintext.push(FrameKind::Binary as u8);
    forged_plaintext.push(0x01 | 0x02); // FIRST | FINAL
    forged_plaintext.extend_from_slice(&(2u32 * 1024 * 1024 * 1024).to_be_bytes());
    let ct = sender.encrypt_with_ad(&[], &forged_plaintext).unwrap();
    let mut wire = Vec::with_capacity(2 + ct.len());
    wire.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    wire.extend_from_slice(&ct);

    let err = decode_protected_record(&wire, &mut receiver).unwrap_err();
    assert_eq!(err.code(), CryptoErrorCode::RecordLengthMismatch);

    // Enforce configurable max_frame_bytes limit even when wire length matches totalLength.
    let (mut s2, mut r2) = keyed_pair();
    let big = vec![0x11; 1024];
    let wire2 = encode_protected_record(FrameKind::Binary, &big, &mut s2).unwrap();
    let err2 = decode_protected_record_with_limit(&wire2, &mut r2, 512).unwrap_err();
    assert_eq!(err2.code(), CryptoErrorCode::FrameTooLarge);
}

#[test]
fn rejects_empty_truncated_reserved_flags_and_tampered_records() {
    let (mut sender, mut receiver) = keyed_pair();

    // Empty record
    assert_eq!(
        decode_protected_record(&[], &mut receiver)
            .unwrap_err()
            .code(),
        CryptoErrorCode::EmptyRecord
    );

    // Truncated record
    let valid = encode_protected_record(FrameKind::Text, b"abc", &mut sender).unwrap();
    assert_eq!(
        decode_protected_record(&valid[..valid.len() - 1], &mut receiver)
            .unwrap_err()
            .code(),
        CryptoErrorCode::RecordTruncated
    );

    // Tampered ciphertext does not advance nonce
    let nonce_before = receiver.nonce();
    let mut tampered = valid.clone();
    *tampered.last_mut().unwrap() ^= 0x80;
    assert_eq!(
        decode_protected_record(&tampered, &mut receiver)
            .unwrap_err()
            .code(),
        CryptoErrorCode::AuthenticationFailed
    );
    assert_eq!(receiver.nonce(), nonce_before);

    // Reserved flag bit set in authenticated chunk header
    let (mut s2, mut r2) = keyed_pair();
    let ct = s2.encrypt_with_ad(&[], &[0x00, 0x07, 0, 0, 0, 0]).unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    wire.extend_from_slice(&ct);
    assert_eq!(
        decode_protected_record(&wire, &mut r2).unwrap_err().code(),
        CryptoErrorCode::ReservedChunkFlagSet
    );

    // Missing FIRST flag
    let (mut s3, mut r3) = keyed_pair();
    let ct = s3.encrypt_with_ad(&[], &[0x00, 0x02, 0, 0, 0, 0]).unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    wire.extend_from_slice(&ct);
    assert_eq!(
        decode_protected_record(&wire, &mut r3).unwrap_err().code(),
        CryptoErrorCode::MissingFirstFlag
    );

    // Invalid frame kind byte
    let (mut s4, mut r4) = keyed_pair();
    let ct = s4.encrypt_with_ad(&[], &[0x02, 0x03, 0, 0, 0, 0]).unwrap();
    let mut wire = Vec::new();
    wire.extend_from_slice(&(ct.len() as u16).to_be_bytes());
    wire.extend_from_slice(&ct);
    assert_eq!(
        decode_protected_record(&wire, &mut r4).unwrap_err().code(),
        CryptoErrorCode::InvalidFrameKind
    );
}
