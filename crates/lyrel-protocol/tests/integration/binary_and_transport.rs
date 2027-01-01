use bytes::Bytes;
use lyrel_protocol::binary::{
    demux::{BinaryFrame, decode_binary_frame},
    host_route::{
        HOST_ROUTE_OPCODE, HostRouteError, decode_host_route_frame, encode_host_route_frame,
    },
    terminal::{
        TerminalFrameError, TerminalReplayMetadata, TerminalResizeIntent, TerminalResizePayload,
        TerminalStreamFrame, TerminalStreamOpcode, decode_terminal_replay_metadata,
        decode_terminal_resize_payload, decode_terminal_stream_frame,
        encode_terminal_replay_metadata, encode_terminal_resize_payload,
        encode_terminal_stream_frame,
    },
};
use lyrel_protocol::limits::MAX_HOST_ROUTE_ID_BYTES;

#[test]
fn terminal_frames_roundtrip_zero_copy_via_demux() {
    for opcode in [
        TerminalStreamOpcode::Output,
        TerminalStreamOpcode::Input,
        TerminalStreamOpcode::Resize,
        TerminalStreamOpcode::Snapshot,
        TerminalStreamOpcode::Restore,
        TerminalStreamOpcode::ReplayBegin,
        TerminalStreamOpcode::ReplayData,
        TerminalStreamOpcode::ReplayEnd,
    ] {
        let payload = Bytes::from_static(b"hello-pty");
        let frame = TerminalStreamFrame {
            opcode,
            slot: 42,
            payload: payload.clone(),
        };
        let wire = encode_terminal_stream_frame(&frame);
        assert_eq!(wire[0], opcode as u8);
        assert_eq!(wire[1], 42);

        let decoded = decode_terminal_stream_frame(wire.clone()).unwrap();
        assert_eq!(decoded, frame);

        // Zero-copy check: payload shares backing storage with input wire Bytes.
        assert_eq!(decoded.payload.as_ptr(), unsafe { wire.as_ptr().add(2) });

        let demuxed = decode_binary_frame(wire).unwrap();
        assert_eq!(demuxed, BinaryFrame::Terminal(frame));
    }

    // Truncated header rejected.
    assert_eq!(
        decode_terminal_stream_frame(Bytes::from_static(&[0x01])).unwrap_err(),
        TerminalFrameError::Truncated
    );

    // Resize payload supports claim/update and rejects zero dimensions.
    let resize = TerminalResizePayload {
        rows: 40,
        cols: 120,
        intent: Some(TerminalResizeIntent::Claim),
    };
    let resize_bytes = encode_terminal_resize_payload(&resize).unwrap();
    assert_eq!(
        decode_terminal_resize_payload(&resize_bytes).unwrap(),
        resize
    );
    assert!(decode_terminal_resize_payload(br#"{"rows":0,"cols":80}"#).is_err());
    assert!(decode_terminal_resize_payload(&[0xff, 0xfe]).is_err());

    // ReplayBegin metadata validation.
    let replay = TerminalReplayMetadata {
        rows: 24,
        cols: 80,
        retained_history_lines: 500,
    };
    let replay_bytes = encode_terminal_replay_metadata(&replay).unwrap();
    assert_eq!(
        decode_terminal_replay_metadata(&replay_bytes).unwrap(),
        replay
    );
    assert!(
        decode_terminal_replay_metadata(br#"{"rows":24,"cols":0,"retainedHistoryLines":0}"#)
            .is_err()
    );
}

#[test]
fn host_route_roundtrips_zero_copy_and_enforces_route_id_and_utf8() {
    let inner = Bytes::from_static(b"\x01\x03pty-output");
    let wire = encode_host_route_frame("host-alpha", &inner).unwrap();
    assert_eq!(wire[0], HOST_ROUTE_OPCODE);
    assert_eq!(&wire[1..3], &[0x00, 0x0a]);
    assert_eq!(&wire[3..13], b"host-alpha");

    let decoded = decode_host_route_frame(wire.clone()).unwrap();
    assert_eq!(decoded.route_id, "host-alpha");
    assert_eq!(decoded.payload, inner);
    assert_eq!(decoded.payload.as_ptr(), unsafe { wire.as_ptr().add(13) });

    assert_eq!(
        decode_binary_frame(wire).unwrap(),
        BinaryFrame::HostRoute(decoded)
    );

    // Empty and oversized route IDs rejected.
    assert_eq!(
        encode_host_route_frame("", b"x").unwrap_err(),
        HostRouteError::InvalidRouteIdLength(0)
    );
    let too_long = "a".repeat(MAX_HOST_ROUTE_ID_BYTES + 1);
    assert_eq!(
        encode_host_route_frame(&too_long, b"x").unwrap_err(),
        HostRouteError::InvalidRouteIdLength(MAX_HOST_ROUTE_ID_BYTES + 1)
    );

    // Invalid UTF-8 routeId rejected.
    let mut bad_utf8 = vec![HOST_ROUTE_OPCODE, 0x00, 0x02, 0xff, 0xfe];
    bad_utf8.extend_from_slice(b"ok");
    assert_eq!(
        decode_host_route_frame(Bytes::from(bad_utf8)).unwrap_err(),
        HostRouteError::InvalidUtf8
    );

    // Zero length routeId in wire frame rejected.
    assert_eq!(
        decode_host_route_frame(Bytes::from_static(&[0x30, 0x00, 0x00])).unwrap_err(),
        HostRouteError::InvalidRouteIdLength(0)
    );
}

#[test]
fn file_transfer_enforces_exact_metadata_length_strict_utf8_and_no_trailing_bytes() {
    use lyrel_protocol::binary::file_transfer::{
        FileBeginMetadata, FileEncoding, FileTransferError, FileTransferFrame,
        decode_file_transfer_frame, encode_file_transfer_frame,
    };

    let begin = FileTransferFrame::Begin {
        request_id: "req-42".to_owned(),
        metadata: FileBeginMetadata {
            mime: "text/plain".to_owned(),
            size: 128,
            encoding: FileEncoding::Utf8,
            modified_at: "2026-12-26T00:00:00Z".to_owned(),
            revision: Some("rev-1".to_owned()),
            file_name: Some("notes.txt".to_owned()),
        },
    };
    let begin_wire = encode_file_transfer_frame(&begin).unwrap();
    assert_eq!(begin_wire[0], 0x10);
    assert_eq!(begin_wire[1], 6);
    assert_eq!(
        decode_binary_frame(begin_wire.clone()).unwrap(),
        BinaryFrame::FileTransfer(begin)
    );

    // Corrupt metaLen (mismatch with remaining bytes) rejected.
    let mut bad_meta_len = begin_wire.to_vec();
    let declared = u16::from_be_bytes([bad_meta_len[8], bad_meta_len[9]]);
    let mismatched = (declared - 1).to_be_bytes();
    bad_meta_len[8..10].copy_from_slice(&mismatched);
    assert_eq!(
        decode_file_transfer_frame(Bytes::from(bad_meta_len)).unwrap_err(),
        FileTransferError::MetadataLengthMismatch {
            declared: usize::from(declared - 1),
            actual: usize::from(declared),
        }
    );

    // Invalid UTF-8 requestId rejected.
    let bad_req_id = Bytes::from_static(&[0x12, 0x02, 0xff, 0xfe]);
    assert_eq!(
        decode_file_transfer_frame(bad_req_id).unwrap_err(),
        FileTransferError::InvalidUtf8
    );

    // FileChunk is zero-copy.
    let chunk_payload = Bytes::from_static(b"binary-chunk-bytes");
    let chunk = FileTransferFrame::Chunk {
        request_id: "req-42".to_owned(),
        payload: chunk_payload.clone(),
    };
    let chunk_wire = encode_file_transfer_frame(&chunk).unwrap();
    let decoded_chunk = decode_file_transfer_frame(chunk_wire.clone()).unwrap();
    match decoded_chunk {
        FileTransferFrame::Chunk { payload, .. } => {
            assert_eq!(payload, chunk_payload);
            assert_eq!(payload.as_ptr(), unsafe { chunk_wire.as_ptr().add(2 + 6) });
        }
        other => panic!("expected Chunk, got {other:?}"),
    }

    // FileEnd forbids trailing bytes.
    let end = FileTransferFrame::End {
        request_id: "req-42".to_owned(),
    };
    let end_wire = encode_file_transfer_frame(&end).unwrap();
    assert_eq!(
        decode_binary_frame(end_wire.clone()).unwrap(),
        BinaryFrame::FileTransfer(end)
    );
    let mut end_with_trailing = end_wire.to_vec();
    end_with_trailing.push(0x00);
    assert_eq!(
        decode_file_transfer_frame(Bytes::from(end_with_trailing)).unwrap_err(),
        FileTransferError::TrailingBytes(1)
    );
}

#[test]
fn plugin_frames_roundtrip_zero_copy_and_reject_nested_bytes_and_reserved_opcodes() {
    use lyrel_protocol::binary::plugin::{
        PluginFrame, PluginFrameError, PluginValue, assert_plugin_wire_value, decode_plugin_frame,
        encode_plugin_frame,
    };
    use std::collections::BTreeMap;

    let payload = Bytes::from_static(b"\xde\xad\xbe\xef");
    let event = PluginFrame::Event {
        subscription_id: "sub-1".to_owned(),
        payload: payload.clone(),
    };
    let event_wire = encode_plugin_frame(&event).unwrap();
    assert_eq!(event_wire[0], 0x20);
    assert_eq!(
        decode_binary_frame(event_wire.clone()).unwrap(),
        BinaryFrame::Plugin(event)
    );

    let output = PluginFrame::Output {
        request_id: "rpc-1".to_owned(),
        payload: payload.clone(),
    };
    let output_wire = encode_plugin_frame(&output).unwrap();
    assert_eq!(output_wire[0], 0x21);
    match decode_plugin_frame(output_wire.clone()).unwrap() {
        PluginFrame::Output { payload: p, .. } => {
            assert_eq!(p, payload);
            assert_eq!(p.as_ptr(), unsafe { output_wire.as_ptr().add(2 + 5) });
        }
        other => panic!("expected Output, got {other:?}"),
    }

    let input = PluginFrame::Input {
        request_id: "rpc-2".to_owned(),
        plugin_id: "com.lyrel.demo".to_owned(),
        method: "upload".to_owned(),
        payload: payload.clone(),
    };
    let input_wire = encode_plugin_frame(&input).unwrap();
    assert_eq!(input_wire[0], 0x22);
    assert_eq!(
        decode_binary_frame(input_wire).unwrap(),
        BinaryFrame::Plugin(input)
    );

    // Reserved plugin opcode 0x23..=0x2f is rejected by demux.
    assert!(matches!(
        decode_binary_frame(Bytes::from_static(&[0x23, 0x01, b'a'])),
        Err(lyrel_protocol::binary::demux::BinaryFrameError::UnknownOpcode(0x23))
    ));

    // Invalid UTF-8 in plugin ID rejected.
    assert_eq!(
        decode_plugin_frame(Bytes::from_static(&[0x20, 0x01, 0xff, 0x01])).unwrap_err(),
        PluginFrameError::InvalidUtf8
    );

    // Top-level bytes allowed; nested bytes inside object/array rejected.
    assert!(assert_plugin_wire_value(&PluginValue::Bytes(payload.clone()), "arg").is_ok());

    let nested_in_array = PluginValue::Array(vec![
        PluginValue::Bool(true),
        PluginValue::Bytes(payload.clone()),
    ]);
    assert_eq!(
        assert_plugin_wire_value(&nested_in_array, "arg").unwrap_err(),
        PluginFrameError::NestedBytes {
            path: "arg[1]".to_owned()
        }
    );

    let mut map = BTreeMap::new();
    map.insert("data".to_owned(), PluginValue::Bytes(payload));
    let nested_in_obj = PluginValue::Object(map);
    assert_eq!(
        assert_plugin_wire_value(&nested_in_obj, "arg").unwrap_err(),
        PluginFrameError::NestedBytes {
            path: "arg.data".to_owned()
        }
    );
}

#[test]
fn diff_frames_match_paseo_golden_vectors_utf16_runs_and_batch_packing() {
    use lyrel_protocol::binary::diff::{
        DIFF_MAX_SAFE_UINT, DiffBegin, DiffBodies, DiffBody, DiffChange, DiffContentKind, DiffEnd,
        DiffEntry, DiffError, DiffErrorCode, DiffFrame, DiffFrameError, DiffHighlightStyle,
        DiffLineKind, DiffRun, DiffStreamHunk, DiffStreamLine, decode_diff_frame,
        encode_diff_frame, pack_diff_bodies,
    };

    // Exact Paseo v0.22.4 empty Begin golden vector.
    let begin_empty = DiffFrame::Begin(DiffBegin {
        slot: 0,
        revision: 1,
        base_revision: 0,
        base_sha: String::new(),
        head_sha: String::new(),
        merge_base_sha: String::new(),
        entries: vec![],
    });
    let empty_bytes = encode_diff_frame(&begin_empty).unwrap();
    assert_eq!(&empty_bytes[..], &[64, 0, 1, 1, 0, 0, 0, 0, 0]);
    assert_eq!(
        decode_binary_frame(empty_bytes).unwrap(),
        BinaryFrame::Diff(begin_empty)
    );

    // Exact Paseo v0.22.4 non-BMP vector: "😀e\u{0301}" = 7 UTF-8 bytes, 4 UTF-16 code units.
    let non_bmp_vec: [u8; 25] = [
        65, 0, 1, 1, 1, 1, 120, 1, 0, 0, 1, 1, 1, 129, 7, 240, 159, 152, 128, 101, 204, 129, 1, 3,
        4,
    ];
    let non_bmp_frame = DiffFrame::Bodies(DiffBodies {
        slot: 0,
        revision: 1,
        files: vec![DiffBody {
            path: "x".to_owned(),
            hunks: vec![DiffStreamHunk {
                old_start: 0,
                old_count: 0,
                new_start: 1,
                new_count: 1,
                lines: vec![DiffStreamLine {
                    kind: DiffLineKind::Add,
                    content: "😀e\u{0301}".to_owned(),
                    runs: Some(vec![DiffRun {
                        style: DiffHighlightStyle::String,
                        length: 4,
                    }]),
                }],
            }],
        }],
    });
    assert_eq!(
        &encode_diff_frame(&non_bmp_frame).unwrap()[..],
        &non_bmp_vec
    );
    assert_eq!(decode_diff_frame(&non_bmp_vec).unwrap(), non_bmp_frame);

    // Unknown highlight style byte (255) maps to None for Paseo wire compatibility.
    let mut unknown_style = non_bmp_vec;
    unknown_style[23] = 255;
    let decoded_unknown_style = decode_diff_frame(&unknown_style).unwrap();
    match decoded_unknown_style {
        DiffFrame::Bodies(b) => {
            assert_eq!(
                b.files[0].hunks[0].lines[0].runs.as_ref().unwrap()[0].style,
                DiffHighlightStyle::None
            );
        }
        other => panic!("expected Bodies, got {other:?}"),
    }

    // UTF-16 run mismatch (e.g. length=1 or length=7 UTF-8 bytes) is rejected!
    let bad_run_frame = DiffFrame::Bodies(DiffBodies {
        slot: 0,
        revision: 1,
        files: vec![DiffBody {
            path: "x".to_owned(),
            hunks: vec![DiffStreamHunk {
                old_start: 0,
                old_count: 0,
                new_start: 1,
                new_count: 1,
                lines: vec![DiffStreamLine {
                    kind: DiffLineKind::Add,
                    content: "😀e\u{0301}".to_owned(),
                    runs: Some(vec![DiffRun {
                        style: DiffHighlightStyle::Keyword,
                        length: 7,
                    }]),
                }],
            }],
        }],
    });
    assert_eq!(
        encode_diff_frame(&bad_run_frame).unwrap_err(),
        DiffFrameError::RunsDoNotCoverLine
    );

    // End frame with MAX_SAFE_UINT revision, error code, truncation, trailing bytes.
    let end = DiffFrame::End(DiffEnd {
        slot: 1,
        revision: DIFF_MAX_SAFE_UINT,
        diff_too_large: true,
        omitted: vec!["a.ts".to_owned()],
        error: Some(DiffError {
            code: DiffErrorCode::RefNotFound,
            message: "missing".to_owned(),
        }),
    });
    let end_wire = encode_diff_frame(&end).unwrap();
    assert_eq!(decode_diff_frame(&end_wire).unwrap(), end);
    for len in 0..end_wire.len() {
        assert!(decode_diff_frame(&end_wire[..len]).is_err());
    }
    let mut trailing = end_wire.to_vec();
    trailing.push(0);
    assert_eq!(
        decode_diff_frame(&trailing).unwrap_err(),
        DiffFrameError::TrailingBytes
    );

    // Binary entry with body=true forbidden on both encode and decode.
    let bad_begin = DiffFrame::Begin(DiffBegin {
        slot: 0,
        revision: 1,
        base_revision: 0,
        base_sha: String::new(),
        head_sha: String::new(),
        merge_base_sha: String::new(),
        entries: vec![DiffEntry {
            path: "img.png".to_owned(),
            old_path: None,
            change: DiffChange::Added,
            content: DiffContentKind::Binary,
            additions: 0,
            deletions: 0,
            body: true,
        }],
    });
    assert_eq!(
        encode_diff_frame(&bad_begin).unwrap_err(),
        DiffFrameError::BinaryEntryWithBody
    );

    // All 23 highlight styles (0..=22) round-trip cleanly.
    for style in DiffHighlightStyle::ALL {
        let f = DiffFrame::Bodies(DiffBodies {
            slot: 0,
            revision: 1,
            files: vec![DiffBody {
                path: "s.rs".to_owned(),
                hunks: vec![DiffStreamHunk {
                    old_start: 1,
                    old_count: 1,
                    new_start: 1,
                    new_count: 1,
                    lines: vec![DiffStreamLine {
                        kind: DiffLineKind::Context,
                        content: "a".to_owned(),
                        runs: Some(vec![DiffRun { style, length: 1 }]),
                    }],
                }],
            }],
        });
        assert_eq!(
            decode_diff_frame(&encode_diff_frame(&f).unwrap()).unwrap(),
            f
        );
    }
    assert_eq!(DiffHighlightStyle::ALL.len(), 23);

    // All 5 non-null error codes (wire 1..=5) round-trip cleanly.
    for code in [
        DiffErrorCode::NotGitRepo,
        DiffErrorCode::RefNotFound,
        DiffErrorCode::InvalidCompare,
        DiffErrorCode::TooManySubscriptions,
        DiffErrorCode::Unknown,
    ] {
        let f = DiffFrame::End(DiffEnd {
            slot: 0,
            revision: 1,
            diff_too_large: false,
            omitted: vec![],
            error: Some(DiffError {
                code,
                message: "err".to_owned(),
            }),
        });
        assert_eq!(
            decode_diff_frame(&encode_diff_frame(&f).unwrap()).unwrap(),
            f
        );
    }

    // Batch packer splits around DIFF_BATCH_BYTES (256 KiB).
    let chunk_line = "x".repeat(150 * 1024);
    let make_body = |name: &str| DiffBody {
        path: name.to_owned(),
        hunks: vec![DiffStreamHunk {
            old_start: 1,
            old_count: 1,
            new_start: 1,
            new_count: 1,
            lines: vec![DiffStreamLine {
                kind: DiffLineKind::Add,
                content: chunk_line.clone(),
                runs: None,
            }],
        }],
    };
    let batches = pack_diff_bodies(0, 7, vec![make_body("a"), make_body("b")]).unwrap();
    assert_eq!(batches.len(), 2);
    assert_eq!(batches[0].files.len(), 1);
    assert_eq!(batches[1].files.len(), 1);
}

#[test]
fn network_tunnel_roundtrips_all_8_frame_types_and_enforces_header_and_limits() {
    use lyrel_protocol::binary::network_tunnel::{
        NETWORK_TUNNEL_HEADER_BYTES, NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES,
        NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES, NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS,
        NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES, NETWORK_TUNNEL_MAX_WINDOW_BYTES,
        NETWORK_TUNNEL_PROTOCOL_VERSION, NetworkTunnelCloseReason, NetworkTunnelCodecErrorCode,
        NetworkTunnelFrame, decode_network_tunnel_frame, encode_network_tunnel_frame,
    };

    assert_eq!(NETWORK_TUNNEL_PROTOCOL_VERSION, 1);
    assert_eq!(NETWORK_TUNNEL_HEADER_BYTES, 16);
    assert_eq!(NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES, 64 * 1024);
    assert_eq!(NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES, 512 * 1024);
    assert_eq!(
        NETWORK_TUNNEL_INITIAL_CONNECTION_WINDOW_BYTES,
        4 * 1024 * 1024
    );
    assert_eq!(NETWORK_TUNNEL_MAX_WINDOW_BYTES, 0x7fff_ffff);
    assert_eq!(NETWORK_TUNNEL_MAX_CONCURRENT_STREAMS, 256);

    let data_bytes = Bytes::from_static(b"tunneled-payload");
    let frames = vec![
        NetworkTunnelFrame::Open {
            stream_id: 1,
            host: "127.0.0.1".to_owned(),
            port: 8080,
            flags: 0,
        },
        NetworkTunnelFrame::Opened {
            stream_id: 1,
            initial_window_bytes: NETWORK_TUNNEL_INITIAL_STREAM_WINDOW_BYTES,
            flags: 0,
        },
        NetworkTunnelFrame::Data {
            stream_id: 1,
            data: data_bytes.clone(),
            flags: 0,
        },
        NetworkTunnelFrame::WindowUpdate {
            stream_id: 0,
            credit_bytes: 1024,
            flags: 0,
        },
        NetworkTunnelFrame::HalfClose {
            stream_id: 1,
            flags: 0,
        },
        NetworkTunnelFrame::Close {
            stream_id: 1,
            reason: NetworkTunnelCloseReason::Reset,
            message: Some("bye".to_owned()),
            flags: 0,
        },
        NetworkTunnelFrame::Ping {
            payload: Bytes::from_static(b"ping"),
            flags: 0,
        },
        NetworkTunnelFrame::Pong {
            payload: Bytes::from_static(b"pong"),
            flags: 0,
        },
    ];

    for frame in frames {
        let wire = encode_network_tunnel_frame(&frame).unwrap();
        assert_eq!(wire[0], 1);
        assert_eq!(&wire[12..16], &[0, 0, 0, 0]);
        let decoded = decode_network_tunnel_frame(wire.clone()).unwrap();
        if let NetworkTunnelFrame::Data { data, .. } = &decoded {
            assert_eq!(data.as_ptr(), unsafe { wire.as_ptr().add(16) });
        }
        assert_eq!(decoded, frame);
    }

    // All 12 close reasons (0..=11) round-trip cleanly.
    assert_eq!(NetworkTunnelCloseReason::ALL.len(), 12);
    for reason in NetworkTunnelCloseReason::ALL {
        let frame = NetworkTunnelFrame::Close {
            stream_id: 9,
            reason,
            message: None,
            flags: 0,
        };
        assert_eq!(
            decode_network_tunnel_frame(encode_network_tunnel_frame(&frame).unwrap()).unwrap(),
            frame
        );
    }

    // Header validation errors.
    assert_eq!(
        decode_network_tunnel_frame(Bytes::from_static(&[1, 5, 0]))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::TruncatedHeader
    );
    let mut bad_ver = [0u8; 16];
    bad_ver[0] = 2;
    bad_ver[1] = 5;
    bad_ver[7] = 1;
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_ver))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::UnsupportedVersion
    );
    let mut bad_reserved = [0u8; 16];
    bad_reserved[0] = 1;
    bad_reserved[1] = 5;
    bad_reserved[7] = 1;
    bad_reserved[15] = 1;
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_reserved))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::InvalidReserved
    );
    let mut bad_len = [0u8; 16];
    bad_len[0] = 1;
    bad_len[1] = 5;
    bad_len[7] = 1;
    bad_len[11] = 4;
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_len))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::LengthMismatch
    );
    let mut unknown_type = [0u8; 16];
    unknown_type[0] = 1;
    unknown_type[1] = 99;
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&unknown_type))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::UnknownFrameType
    );

    // Oversized Data (> 64 KiB) rejected on encode and decode.
    let big_data = NetworkTunnelFrame::Data {
        stream_id: 1,
        data: Bytes::from(vec![0u8; NETWORK_TUNNEL_MAX_DATA_PAYLOAD_BYTES + 1]),
        flags: 0,
    };
    assert_eq!(
        encode_network_tunnel_frame(&big_data).unwrap_err().code,
        NetworkTunnelCodecErrorCode::PayloadTooLarge
    );

    // Invalid UTF-8 in Open host rejected.
    let mut bad_host = vec![1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 6, 0, 0, 0, 0];
    bad_host.extend_from_slice(&[0x00, 0x50, 0x00, 0x02, 0xff, 0xfe]);
    assert_eq!(
        decode_network_tunnel_frame(Bytes::from(bad_host))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::InvalidUtf8
    );

    // Ping requires streamId == 0; WindowUpdate rejects creditBytes == 0.
    let mut bad_ping = [0u8; 16];
    bad_ping[0] = 1;
    bad_ping[1] = 7;
    bad_ping[7] = 1;
    assert_eq!(
        decode_network_tunnel_frame(Bytes::copy_from_slice(&bad_ping))
            .unwrap_err()
            .code,
        NetworkTunnelCodecErrorCode::InvalidStreamId
    );
    assert_eq!(
        encode_network_tunnel_frame(&NetworkTunnelFrame::WindowUpdate {
            stream_id: 1,
            credit_bytes: 0,
            flags: 0,
        })
        .unwrap_err()
        .code,
        NetworkTunnelCodecErrorCode::InvalidPayload
    );
}

#[test]
fn frame_transport_covers_compression_chunking_bomb_guard_interleaving_and_reset() {
    use lyrel_protocol::frame_transport::{
        DeflateRawCodec, FRAME_CODEC_DEFLATE_RAW, FRAME_FLAG_ENCODED, FRAME_FLAG_END,
        FRAME_FLAG_START, FRAME_TRANSPORT_OPCODE, FRAME_TRANSPORT_VERSION, FrameCodec,
        FrameTransport, FrameTransportConfig, FrameTransportError, TransportFrame,
        select_frame_codec,
    };
    use lyrel_protocol::limits::{
        DEFAULT_FRAME_COMPRESSION_MIN_BYTES, MAX_WEBSOCKET_MESSAGE_BYTES,
    };

    // Deterministic codec selection prefers server order.
    let deflate: Box<dyn FrameCodec> = Box::new(DeflateRawCodec);
    assert_eq!(deflate.id(), FRAME_CODEC_DEFLATE_RAW);
    assert_eq!(
        select_frame_codec(
            &["zstd".to_owned(), "deflate-raw".to_owned()],
            &[FRAME_CODEC_DEFLATE_RAW]
        ),
        Some(FRAME_CODEC_DEFLATE_RAW)
    );
    assert_eq!(
        select_frame_codec(&["brotli".to_owned()], &[FRAME_CODEC_DEFLATE_RAW]),
        None
    );

    let cfg = FrameTransportConfig::default();
    assert_eq!(cfg.min_compress_bytes, DEFAULT_FRAME_COMPRESSION_MIN_BYTES);
    assert_eq!(cfg.max_message_bytes, MAX_WEBSOCKET_MESSAGE_BYTES);

    // 1. Small frame (< 1024 B) stays raw without 0x31 wrapper.
    let sender = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 64 * 1024,
        ..FrameTransportConfig::default()
    })
    .unwrap();
    let mut receiver = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 64 * 1024,
        ..FrameTransportConfig::default()
    })
    .unwrap();

    let small = TransportFrame::Text("a".repeat(DEFAULT_FRAME_COMPRESSION_MIN_BYTES - 1));
    let wire_small = sender.encode_outbound(small.clone()).unwrap();
    assert_eq!(wire_small, vec![small.clone()]);
    assert_eq!(
        receiver.decode_inbound(wire_small[0].clone()).unwrap(),
        Some(small)
    );

    // 2. Large compressible text frame compresses to single 0x07 frame and round-trips.
    let large_text = "Lyrel frame transport test! ".repeat(200);
    let wire_large = sender
        .encode_outbound(TransportFrame::Text(large_text.clone()))
        .unwrap();
    assert_eq!(wire_large.len(), 1);
    let TransportFrame::Binary(ref b0) = wire_large[0] else {
        panic!("expected binary 0x31 frame");
    };
    assert_eq!(
        &b0[..4],
        &[
            FRAME_TRANSPORT_OPCODE,
            FRAME_TRANSPORT_VERSION,
            0,
            FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED
        ]
    );
    assert!(b0.len() < large_text.len() / 4);
    assert_eq!(
        receiver.decode_inbound(wire_large[0].clone()).unwrap(),
        Some(TransportFrame::Text(large_text))
    );

    // 3. Incompressible payload (compressed >= raw - 4) skips 0x31 wrapper.
    let mut prng: u32 = 0x1234_5678;
    let random_bytes: Vec<u8> = (0..4096)
        .map(|_| {
            prng = prng.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (prng >> 24) as u8
        })
        .collect();
    let incompressible = TransportFrame::Binary(Bytes::from(random_bytes));
    let wire_incomp = sender.encode_outbound(incompressible.clone()).unwrap();
    assert_eq!(wire_incomp, vec![incompressible]);

    // 4. inner_already_encoded: outer 0x30 enclosing inner 0x31 v1 FLAG_ENCODED skips re-compression.
    let big_inner_text = (0..2000)
        .map(|i| format!("row-{i}:{:x}\n", (i as u32).wrapping_mul(2_654_435_761)))
        .collect::<String>();
    let big_wire = sender
        .encode_outbound(TransportFrame::Text(big_inner_text))
        .unwrap();
    let TransportFrame::Binary(ref inner_encoded) = big_wire[0] else {
        panic!("expected encoded inner frame");
    };
    let already_routed = encode_host_route_frame("route-1", inner_encoded).unwrap();
    assert!(already_routed.len() > DEFAULT_FRAME_COMPRESSION_MIN_BYTES);
    let forwarded = sender
        .encode_outbound(TransportFrame::Binary(already_routed.clone()))
        .unwrap();
    assert_eq!(forwarded, vec![TransportFrame::Binary(already_routed)]);

    // 5. outbound_chunking_enabled = false: allows single 0x07 frame, rejects oversized single frame
    // and rejects inbound multi-chunk or raw 0x31 frames.
    let mut no_chunk = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 512,
        outbound_chunking_enabled: false,
        ..FrameTransportConfig::default()
    })
    .unwrap();
    let compressible_over_budget = "z".repeat(4000);
    let single_07 = no_chunk
        .encode_outbound(TransportFrame::Text(compressible_over_budget.clone()))
        .unwrap();
    assert_eq!(single_07.len(), 1);
    assert_eq!(
        no_chunk.decode_inbound(single_07[0].clone()).unwrap(),
        Some(TransportFrame::Text(compressible_over_budget))
    );
    let mut prng2: u32 = 0xdead_beef;
    let oversized_incomp: Vec<u8> = (0..2048)
        .map(|_| {
            prng2 = prng2.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (prng2 >> 24) as u8
        })
        .collect();
    assert_eq!(
        no_chunk
            .encode_outbound(TransportFrame::Binary(Bytes::from(oversized_incomp)))
            .unwrap_err(),
        FrameTransportError::MessageTooLarge
    );
    // Raw 0x31 (without ENCODED) rejected when chunking disabled.
    assert!(matches!(
        no_chunk.decode_inbound(TransportFrame::Binary(Bytes::from_static(&[
            0x31, 1, 0, 0x03, b'a'
        ]))),
        Err(FrameTransportError::InvalidHeader(_))
    ));

    // 6. Multi-chunk compression + reassembly + interleaving + ENCODED flip + reset().
    let chunk_sender = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 64,
        ..FrameTransportConfig::default()
    })
    .unwrap();
    let mut chunk_receiver = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 64,
        ..FrameTransportConfig::default()
    })
    .unwrap();
    let multi_text = (0..80)
        .map(|i| format!("line-{i}: value={}\n", i * 7919))
        .collect::<String>();
    let chunks = chunk_sender
        .encode_outbound(TransportFrame::Text(multi_text.clone()))
        .unwrap();
    assert!(chunks.len() > 2);
    // Feed first chunk -> still assembling.
    assert_eq!(
        chunk_receiver.decode_inbound(chunks[0].clone()).unwrap(),
        None
    );
    assert!(chunk_receiver.is_assembling());
    // Interleaved non-0x31 frame is rejected!
    assert_eq!(
        chunk_receiver
            .decode_inbound(TransportFrame::Text("interleave".to_owned()))
            .unwrap_err(),
        FrameTransportError::InterruptedSequence
    );
    assert!(!chunk_receiver.is_assembling());

    // Mid-sequence ENCODED flip rejected.
    assert_eq!(
        chunk_receiver.decode_inbound(chunks[0].clone()).unwrap(),
        None
    );
    let mut flipped = match &chunks[1] {
        TransportFrame::Binary(b) => b.to_vec(),
        _ => panic!("expected binary chunk"),
    };
    flipped[3] ^= FRAME_FLAG_ENCODED;
    assert_eq!(
        chunk_receiver
            .decode_inbound(TransportFrame::Binary(Bytes::from(flipped)))
            .unwrap_err(),
        FrameTransportError::EncodingChanged
    );

    // Mid-sequence kind flip rejected.
    assert_eq!(
        chunk_receiver.decode_inbound(chunks[0].clone()).unwrap(),
        None
    );
    let mut kind_flipped = match &chunks[1] {
        TransportFrame::Binary(b) => b.to_vec(),
        _ => panic!("expected binary chunk"),
    };
    kind_flipped[2] = 1;
    assert_eq!(
        chunk_receiver
            .decode_inbound(TransportFrame::Binary(Bytes::from(kind_flipped)))
            .unwrap_err(),
        FrameTransportError::KindChanged
    );

    // reset() clears partial assembly without closing.
    assert_eq!(
        chunk_receiver.decode_inbound(chunks[0].clone()).unwrap(),
        None
    );
    assert!(chunk_receiver.is_assembling());
    chunk_receiver.reset();
    assert!(!chunk_receiver.is_assembling());
    assert!(!chunk_receiver.is_closed());

    // Full clean reassembly succeeds after reset().
    let mut delivered = None;
    for chunk in chunks {
        if let Some(msg) = chunk_receiver.decode_inbound(chunk).unwrap() {
            delivered = Some(msg);
        }
    }
    assert_eq!(delivered, Some(TransportFrame::Text(multi_text)));

    // 7. Strict UTF-8 validated AFTER full reassembly / decompression.
    let invalid_utf8_chunks = [
        TransportFrame::Binary(Bytes::from_static(&[
            0x31,
            1,
            0,
            FRAME_FLAG_START,
            0xf0,
            0x9f,
        ])),
        TransportFrame::Binary(Bytes::from_static(&[
            0x31,
            1,
            0,
            FRAME_FLAG_END,
            0x20,
            0x20,
        ])),
    ];
    assert_eq!(
        chunk_receiver
            .decode_inbound(invalid_utf8_chunks[0].clone())
            .unwrap(),
        None
    );
    assert_eq!(
        chunk_receiver
            .decode_inbound(invalid_utf8_chunks[1].clone())
            .unwrap_err(),
        FrameTransportError::InvalidUtf8
    );

    // 8. Decompression bomb cap enforced DURING streaming decompression.
    let bomb_raw = vec![0u8; 4 * 1024 * 1024]; // 4 MiB zeros -> ~4 KiB compressed
    let bomb_compressed = DeflateRawCodec.encode(&bomb_raw).unwrap();
    assert!(bomb_compressed.len() < 16 * 1024);
    let mut bomb_wire = vec![
        FRAME_TRANSPORT_OPCODE,
        FRAME_TRANSPORT_VERSION,
        1,
        FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED,
    ];
    bomb_wire.extend_from_slice(&bomb_compressed);
    let mut capped_receiver = FrameTransport::with_deflate_raw(FrameTransportConfig {
        frame_bytes: 64 * 1024,
        max_message_bytes: 64 * 1024,
        ..FrameTransportConfig::default()
    })
    .unwrap();
    assert_eq!(
        capped_receiver
            .decode_inbound(TransportFrame::Binary(Bytes::from(bomb_wire)))
            .unwrap_err(),
        FrameTransportError::MessageTooLarge
    );

    // close() rejects subsequent operations.
    capped_receiver.close();
    assert!(capped_receiver.is_closed());
    assert_eq!(
        capped_receiver
            .decode_inbound(TransportFrame::Text("x".to_owned()))
            .unwrap_err(),
        FrameTransportError::Closed
    );
}

fn decode_hex(hex: &str) -> Bytes {
    assert_eq!(hex.len() % 2, 0);
    let mut out = Vec::with_capacity(hex.len() / 2);
    for chunk in hex.as_bytes().as_chunks::<2>().0 {
        let pair = std::str::from_utf8(chunk).unwrap();
        out.push(u8::from_str_radix(pair, 16).unwrap());
    }
    Bytes::from(out)
}

#[test]
fn golden_fixtures_and_attack_edge_cases_pass() {
    use lyrel_protocol::binary::demux::BinaryFrameError;
    use lyrel_protocol::binary::diff::{
        DiffFrame, DiffFrameError, DiffHighlightStyle, decode_diff_frame,
    };
    use lyrel_protocol::binary::file_transfer::{
        FileTransferError, FileTransferFrame, decode_file_transfer_frame,
    };
    use lyrel_protocol::binary::network_tunnel::{
        NetworkTunnelCloseReason, NetworkTunnelFrame, decode_network_tunnel_frame,
    };
    use lyrel_protocol::binary::plugin::{PluginFrame, PluginFrameError, decode_plugin_frame};
    use lyrel_protocol::binary::terminal::TerminalStreamOpcode;
    use lyrel_protocol::frame_transport::{
        DeflateRawCodec, FRAME_FLAG_ENCODED, FRAME_FLAG_END, FRAME_FLAG_START,
        FRAME_TRANSPORT_OPCODE, FRAME_TRANSPORT_VERSION, FrameCodec, FrameTransport,
        FrameTransportConfig, FrameTransportError, TransportFrame,
    };

    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/paseo_v0224_binary_frames.json")).unwrap();

    // Terminal golden vector.
    match decode_binary_frame(decode_hex(fixtures["terminal_output"].as_str().unwrap())).unwrap() {
        BinaryFrame::Terminal(t) => {
            assert_eq!(t.opcode, TerminalStreamOpcode::Output);
            assert_eq!(t.slot, 7);
            assert_eq!(&t.payload[..], b"pty-out");
        }
        other => panic!("expected Terminal, got {other:?}"),
    }

    // FileEnd golden vector.
    assert_eq!(
        decode_binary_frame(decode_hex(fixtures["file_end_req_1"].as_str().unwrap())).unwrap(),
        BinaryFrame::FileTransfer(FileTransferFrame::End {
            request_id: "req-1".to_owned()
        })
    );

    // Plugin Event golden vector.
    assert_eq!(
        decode_binary_frame(decode_hex(fixtures["plugin_event_sub_1"].as_str().unwrap())).unwrap(),
        BinaryFrame::Plugin(PluginFrame::Event {
            subscription_id: "sub-1".to_owned(),
            payload: Bytes::from_static(b"\xde\xad\xbe\xef"),
        })
    );

    // HostRoute golden vector.
    match decode_binary_frame(decode_hex(fixtures["host_route_r1"].as_str().unwrap())).unwrap() {
        BinaryFrame::HostRoute(hr) => {
            assert_eq!(hr.route_id, "r1");
            assert_eq!(&hr.payload[..], b"\x01\x02ab");
        }
        other => panic!("expected HostRoute, got {other:?}"),
    }

    // Diff golden vectors.
    assert!(matches!(
        decode_binary_frame(decode_hex(fixtures["diff_begin_empty"].as_str().unwrap())).unwrap(),
        BinaryFrame::Diff(DiffFrame::Begin(b)) if b.revision == 1 && b.entries.is_empty()
    ));
    match decode_binary_frame(decode_hex(
        fixtures["diff_bodies_non_bmp_utf16_runs"].as_str().unwrap(),
    ))
    .unwrap()
    {
        BinaryFrame::Diff(DiffFrame::Bodies(b)) => {
            let line = &b.files[0].hunks[0].lines[0];
            assert_eq!(line.content, "😀e\u{0301}");
            assert_eq!(
                line.runs.as_ref().unwrap()[0].style,
                DiffHighlightStyle::String
            );
            assert_eq!(line.runs.as_ref().unwrap()[0].length, 4);
        }
        other => panic!("expected Diff Bodies, got {other:?}"),
    }

    // Network tunnel golden vectors.
    assert_eq!(
        decode_network_tunnel_frame(decode_hex(
            fixtures["network_tunnel_half_close_s1"].as_str().unwrap()
        ))
        .unwrap(),
        NetworkTunnelFrame::HalfClose {
            stream_id: 1,
            flags: 0
        }
    );
    assert_eq!(
        decode_network_tunnel_frame(decode_hex(
            fixtures["network_tunnel_window_update_conn_1024"]
                .as_str()
                .unwrap()
        ))
        .unwrap(),
        NetworkTunnelFrame::WindowUpdate {
            stream_id: 0,
            credit_bytes: 1024,
            flags: 0
        }
    );
    assert_eq!(
        decode_network_tunnel_frame(decode_hex(
            fixtures["network_tunnel_close_reset_bye"].as_str().unwrap()
        ))
        .unwrap(),
        NetworkTunnelFrame::Close {
            stream_id: 1,
            reason: NetworkTunnelCloseReason::Reset,
            message: Some("bye".to_owned()),
            flags: 0
        }
    );

    // FrameTransport raw text golden vector.
    let mut ft = FrameTransport::with_deflate_raw(FrameTransportConfig::default()).unwrap();
    assert_eq!(
        ft.decode_inbound(TransportFrame::Binary(decode_hex(
            fixtures["frame_transport_raw_text_chunk_hi"]
                .as_str()
                .unwrap()
        )))
        .unwrap(),
        Some(TransportFrame::Text("hi".to_owned()))
    );

    // Additional malformed edge cases:
    // - Diff reserved opcode 0x43 rejected by demux.
    assert!(matches!(
        decode_binary_frame(Bytes::from_static(&[0x43, 0, 1, 0])),
        Err(BinaryFrameError::UnknownOpcode(0x43))
    ));
    // - Diff varint > 8 bytes rejected.
    assert_eq!(
        decode_diff_frame(&[
            0x40, 0, 1, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01
        ])
        .unwrap_err(),
        DiffFrameError::InvalidVarint
    );
    // - Diff version != 1 rejected.
    assert_eq!(
        decode_diff_frame(&[0x40, 0, 2, 1]).unwrap_err(),
        DiffFrameError::UnknownVersion(2)
    );
    // - Diff invalid UTF-8 string rejected.
    assert_eq!(
        decode_diff_frame(&[0x40, 0, 1, 1, 0, 2, 0xff, 0xfe, 0, 0, 0]).unwrap_err(),
        DiffFrameError::InvalidUtf8
    );
    // - Diff runs without 0x80 flag rejected.
    let bad_runs_flag = [
        0x41, 0, 1, 1, // header
        1, 1, b'a', // 1 file "a"
        1, 1, 1, 1, 1, 1, // 1 hunk, 1 line
        0, 1, b'x', 1, 0, 1, // flags=0 (no 0x80), content="x", runCount=1
    ];
    assert_eq!(
        decode_diff_frame(&bad_runs_flag).unwrap_err(),
        DiffFrameError::RunsWithoutFlag
    );
    // - FileBegin empty mime rejected.
    let empty_mime = br#"{"mime":"","size":0,"encoding":"utf-8","modifiedAt":"t"}"#;
    let mut bad_file = vec![0x10, 1, b'r'];
    bad_file.extend_from_slice(&(empty_mime.len() as u16).to_be_bytes());
    bad_file.extend_from_slice(empty_mime);
    assert!(matches!(
        decode_file_transfer_frame(Bytes::from(bad_file)),
        Err(FileTransferError::InvalidMetadata(_))
    ));
    // - Plugin Input empty pluginId rejected.
    let bad_plugin_hdr = br#"{"pluginId":"","method":"m"}"#;
    let mut bad_plugin = vec![0x22, 1, b'r'];
    bad_plugin.extend_from_slice(&(bad_plugin_hdr.len() as u16).to_be_bytes());
    bad_plugin.extend_from_slice(bad_plugin_hdr);
    assert!(matches!(
        decode_plugin_frame(Bytes::from(bad_plugin)),
        Err(PluginFrameError::InvalidHeader(_))
    ));
    // - FrameTransport compressed invalid UTF-8 rejected after decompression.
    let bad_utf8_comp = DeflateRawCodec.encode(&[0xff, 0xfe, 0xfd]).unwrap();
    let mut bad_utf8_wire = vec![
        FRAME_TRANSPORT_OPCODE,
        FRAME_TRANSPORT_VERSION,
        0, // text
        FRAME_FLAG_START | FRAME_FLAG_END | FRAME_FLAG_ENCODED,
    ];
    bad_utf8_wire.extend_from_slice(&bad_utf8_comp);
    assert_eq!(
        ft.decode_inbound(TransportFrame::Binary(Bytes::from(bad_utf8_wire)))
            .unwrap_err(),
        FrameTransportError::InvalidUtf8
    );
    // - FrameTransport rejects unknown flag bit 0x08 and missing codec on ENCODED.
    assert!(matches!(
        ft.decode_inbound(TransportFrame::Binary(Bytes::from_static(&[
            0x31, 1, 0, 0x0b, b'a'
        ]))),
        Err(FrameTransportError::InvalidHeader(_))
    ));
    assert!(matches!(
        ft.decode_inbound(TransportFrame::Binary(Bytes::from_static(&[
            0x31, 1, 0, 0x03
        ]))),
        Err(FrameTransportError::InvalidHeader(_))
    ));
    let mut no_codec = FrameTransport::new(FrameTransportConfig::default(), None).unwrap();
    assert_eq!(
        no_codec
            .decode_inbound(TransportFrame::Binary(Bytes::from_static(&[
                0x31, 1, 0, 0x07, b'a'
            ])))
            .unwrap_err(),
        FrameTransportError::MissingCodec
    );
}
