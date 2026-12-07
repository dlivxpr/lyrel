use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::thread;
use std::time::Duration;

use lyrel_transport::Endpoint;
use lyrel_wire::frame;
use lyrel_wire::push::{
    BULK, CONTROL, EVENTS, FRAGMENT_BYTES, SURFACE, SURFACE_MAX_BYTES, SurfaceFrame, VERSION,
    VERSION_V3, WORKSPACE_EVENTS,
};

fn loopback_server() -> (TcpListener, Endpoint) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let endpoint = Endpoint::new(listener.local_addr().unwrap());
    (listener, endpoint)
}

#[test]
fn v4_negotiation_and_surface_64kib_and_bulk_16kib_and_workspace_events_caps() {
    assert_eq!(VERSION, 4);
    assert_eq!(VERSION_V3, 3);
    assert_eq!(SURFACE, 4);
    assert_eq!(WORKSPACE_EVENTS, 5);
    assert_eq!(SURFACE_MAX_BYTES, 64 * 1024);

    let (listener, endpoint) = loopback_server();
    let server_endpoint = endpoint.clone();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut mux = server_endpoint.accept_push(stream).unwrap();
        assert_eq!(mux.version(), VERSION);
        mux.read_timeout(Duration::from_secs(3)).unwrap();

        // Receive valid JSON on SURFACE <= 64 KiB and echo it back.
        let frame = loop {
            if let Some((ch, bytes)) = mux.receive().unwrap() {
                assert_eq!(ch, SURFACE);
                let parsed: SurfaceFrame = frame::decode_payload(bytes).unwrap();
                break parsed;
            }
            thread::sleep(Duration::from_millis(1));
        };
        mux.send(SURFACE, &frame).unwrap();

        // Receive valid 16 KiB binary fragment on BULK.
        let bulk_len = loop {
            if let Some((ch, bytes)) = mux.receive().unwrap() {
                assert_eq!(ch, BULK);
                break bytes.len();
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(bulk_len, FRAGMENT_BYTES);

        // Send a workspace event frame on WORKSPACE_EVENTS = 5 (v4 only).
        mux.send(WORKSPACE_EVENTS, &serde_json::json!({"ws": 1}))
            .unwrap();
    });

    let mut client = endpoint.connect_push().unwrap();
    assert_eq!(client.version(), VERSION);
    client.read_timeout(Duration::from_secs(3)).unwrap();

    // 1. Valid JSON on SURFACE <= 64 KiB
    let surface_msg = SurfaceFrame::PaintAck {
        surface_id: "surf-1".into(),
        seq: 7,
    };
    client.send(SURFACE, &surface_msg).unwrap();
    let echoed = loop {
        if let Some((ch, bytes)) = client.receive().unwrap() {
            assert_eq!(ch, SURFACE);
            break frame::decode_payload::<SurfaceFrame>(bytes).unwrap();
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(echoed, surface_msg);

    // 2. Oversize JSON on SURFACE (> 64 KiB) is rejected at send time
    let big_surface = SurfaceFrame::Ops {
        surface_id: "surf-big".into(),
        seq: 1,
        payload: serde_json::Value::String("x".repeat(SURFACE_MAX_BYTES)),
    };
    let send_err = client.send(SURFACE, &big_surface).unwrap_err();
    assert_eq!(send_err.kind(), io::ErrorKind::InvalidInput);

    // 3. BULK remains capped at 16 KiB binary fragments
    let bulk_too_big = vec![0xABu8; FRAGMENT_BYTES + 1];
    assert_eq!(
        client.queue_bytes(BULK, &bulk_too_big).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let bulk_ok = vec![0xCDu8; FRAGMENT_BYTES];
    client.queue_bytes(BULK, &bulk_ok).unwrap();
    while !client.flush().unwrap() {
        thread::sleep(Duration::from_millis(1));
    }

    // 4. WORKSPACE_EVENTS = 5 works on v4 connections.
    let ws_ev = loop {
        if let Some((ch, bytes)) = client.receive().unwrap() {
            assert_eq!(ch, WORKSPACE_EVENTS);
            break frame::decode_payload::<serde_json::Value>(bytes).unwrap();
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(ws_ev, serde_json::json!({"ws": 1}));

    // 5. Clean close.
    server.join().unwrap();
}

#[test]
fn receiver_rejects_oversize_surface_frame_over_64kib() {
    let (listener, endpoint) = loopback_server();
    let server_endpoint = endpoint.clone();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut mux = server_endpoint.accept_push(stream).unwrap();
        mux.read_timeout(Duration::from_secs(3)).unwrap();
        let err = loop {
            match mux.receive() {
                Ok(Some(_)) => panic!("oversize surface frame must be rejected"),
                Ok(None) => thread::sleep(Duration::from_millis(1)),
                Err(e) => break e,
            }
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("oversize surface frame"));
    });

    // Authenticate at v3 and inject a raw SURFACE frame with length = SURFACE_MAX_BYTES + 1.
    let wire = endpoint.connect(VERSION, frame::PUBLIC).unwrap();
    let mut raw = wire.into_stream();
    let mut header = frame::encode_header(SURFACE_MAX_BYTES + 1, VERSION, frame::PUBLIC).unwrap();
    header[6..10].copy_from_slice(&SURFACE.to_le_bytes());
    raw.write_all(&header).unwrap();
    raw.flush().unwrap();
    server.join().unwrap();
}

#[test]
fn v3_client_connects_to_v4_server_can_use_surface_and_cannot_use_workspace_events() {
    let (listener, endpoint) = loopback_server();
    let server_endpoint = endpoint.clone();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut mux = server_endpoint.accept_push(stream).unwrap();
        assert_eq!(mux.version(), VERSION_V3);
        mux.read_timeout(Duration::from_secs(3)).unwrap();
        let surface = loop {
            if let Some((ch, bytes)) = mux.receive().unwrap() {
                assert_eq!(ch, SURFACE);
                break frame::decode_payload::<SurfaceFrame>(bytes).unwrap();
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(
            surface,
            SurfaceFrame::PaintAck {
                surface_id: "s".into(),
                seq: 1,
            }
        );
        let payload = loop {
            if let Some((ch, bytes)) = mux.receive().unwrap() {
                assert_eq!(ch, CONTROL);
                break frame::decode_payload::<serde_json::Value>(bytes).unwrap();
            }
            thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(payload, serde_json::json!({"ping": 1}));
        mux.send(EVENTS, &serde_json::json!({"ok": true})).unwrap();
    });

    let mut client = endpoint.connect_push_version(VERSION_V3).unwrap();
    assert_eq!(client.version(), VERSION_V3);
    // WORKSPACE_EVENTS is forbidden on v3 connections.
    let err = client
        .send(WORKSPACE_EVENTS, &serde_json::json!({"ws": 1}))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::InvalidInput);

    // SURFACE = 4 remains allowed on v3 connections.
    client
        .send(
            SURFACE,
            &SurfaceFrame::PaintAck {
                surface_id: "s".into(),
                seq: 1,
            },
        )
        .unwrap();

    client
        .send(CONTROL, &serde_json::json!({"ping": 1}))
        .unwrap();
    client.read_timeout(Duration::from_secs(3)).unwrap();
    let reply = loop {
        if let Some((ch, bytes)) = client.receive().unwrap() {
            assert_eq!(ch, EVENTS);
            break frame::decode_payload::<serde_json::Value>(bytes).unwrap();
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(reply, serde_json::json!({"ok": true}));
    server.join().unwrap();
}

#[test]
fn v4_client_falls_back_cleanly_to_v3_only_server() {
    let (listener, endpoint) = loopback_server();
    let server_endpoint = endpoint.clone();
    let server = thread::spawn(move || {
        // First connection attempt is v4 -> v3-only server rejects it.
        let (stream1, _) = listener.accept().unwrap();
        assert!(
            server_endpoint
                .accept_push_version(stream1, VERSION_V3)
                .is_err()
        );
        // Second connection attempt is v3 fallback -> v3-only server accepts it.
        let (stream2, _) = listener.accept().unwrap();
        let mut mux = server_endpoint
            .accept_push_version(stream2, VERSION_V3)
            .unwrap();
        assert_eq!(mux.version(), VERSION_V3);
        mux.send(CONTROL, &serde_json::json!({"rollback": "v3"}))
            .unwrap();
    });

    let mut client = endpoint.connect_push().unwrap();
    assert_eq!(client.version(), VERSION_V3);
    client.read_timeout(Duration::from_secs(3)).unwrap();
    let msg = loop {
        if let Some((ch, bytes)) = client.receive().unwrap() {
            assert_eq!(ch, CONTROL);
            break frame::decode_payload::<serde_json::Value>(bytes).unwrap();
        }
        thread::sleep(Duration::from_millis(1));
    };
    assert_eq!(msg, serde_json::json!({"rollback": "v3"}));
    server.join().unwrap();
}
