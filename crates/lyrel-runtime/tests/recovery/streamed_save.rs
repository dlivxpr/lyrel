use std::io::Read;
use std::time::{Duration, Instant};

use lyrel_transport::{Endpoint, Mux};
use lyrel_wire::file::{Baseline, Host, Reply, Target, Version};
use lyrel_wire::frame::decode_payload;
use lyrel_wire::push::{CONTROL, Control};
use lyrel_wire::terminal::{ClientRequest, ClientResponse};
use serde_json::json;
use uuid::Uuid;

use super::{Runtime, await_client, fixture_state};

const BULK: u32 = 3;
const FRAGMENT: usize = 16 * 1024;

fn receive(wire: &mut Mux) -> (u32, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some((channel, bytes)) = wire.receive().unwrap() {
            return (channel, bytes.to_vec());
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for save reply"
        );
    }
}

fn begin(wire: &mut Mux, id: Uuid, target: &Target, baseline: Baseline, contents: &[u8]) {
    wire.send(
        CONTROL,
        &json!({"StartSave": {"id": id, "target": target,
        "baseline": baseline, "candidate": Version::of(contents)}}),
    )
    .unwrap();
    let (channel, bytes) = receive(wire);
    assert_eq!(channel, CONTROL);
    assert_eq!(
        decode_payload::<serde_json::Value>(&bytes).unwrap(),
        json!({"SaveProgress": {"id": id, "received": 0}})
    );
}

fn upload(wire: &mut Mux, bytes: &[u8]) {
    for (index, fragment) in bytes.chunks(FRAGMENT).enumerate() {
        wire.queue_bytes(BULK, fragment).unwrap();
        assert!(wire.flush().unwrap());
        if (index + 1) % 8 == 0 {
            let (channel, _) = receive(wire);
            assert_eq!(channel, CONTROL);
        }
    }
}

fn finish(wire: &mut Mux, id: Uuid) -> ClientResponse {
    wire.send(CONTROL, &json!({"FinishSave": id})).unwrap();
    loop {
        let (channel, bytes) = receive(wire);
        assert_eq!(channel, CONTROL);
        if let Ok(Control::SaveFinished {
            id: finished,
            response,
        }) = decode_payload(&bytes)
        {
            assert_eq!(finished, id);
            return response;
        }
        let message = decode_payload::<serde_json::Value>(&bytes).unwrap();
        assert!(message.get("SaveProgress").is_some(), "{message}");
    }
}

#[test]
fn streamed_save_only_replaces_after_verification_and_reconciles_disconnects() {
    let fixture = fixture_state();
    let _runtime = Runtime::start(fixture.path());
    let mut legacy = await_client(fixture.path());
    let file = fixture.path().join("streamed.bin");
    std::fs::write(&file, b"baseline").unwrap();
    let target = Target {
        host: Host::Runtime,
        path: file.to_str().unwrap().into(),
    };
    let dial = || {
        Endpoint::push_runtime(fixture.path())
            .unwrap()
            .connect_push()
            .unwrap()
    };
    let baseline = Baseline::Version(Version::of(b"baseline"));
    let candidate = (0..4 * 1024 * 1024)
        .map(|byte| (byte * 79 % 251) as u8)
        .collect::<Vec<_>>();
    let id = Uuid::new_v4();
    let mut wire = dial();
    begin(&mut wire, id, &target, baseline, &candidate);
    upload(&mut wire, &candidate[..FRAGMENT * 8]);
    drop(wire);
    let reconcile = |legacy: &mut lyrel_client::Client, id| {
        legacy
            .request(ClientRequest::File(
                lyrel_wire::file::Request::ReconcileStream {
                    id,
                    target: target.clone(),
                    baseline,
                    candidate: Version::of(&candidate),
                },
            ))
            .unwrap()
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match reconcile(&mut legacy, id) {
            ClientResponse::File(Reply::Unchanged) => break,
            ClientResponse::File(Reply::Unresolved) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5))
            }
            reply => panic!("interrupted save did not reconcile: {reply:?}"),
        }
    }
    assert_eq!(std::fs::read(&file).unwrap(), b"baseline");
    legacy
        .request(ClientRequest::File(
            lyrel_wire::file::Request::Acknowledge { id },
        ))
        .unwrap();

    let mut wire = dial();
    for (declared, sent) in [
        (b"correct".as_slice(), b"invalid".as_slice()),
        (b"longer".as_slice(), b"short".as_slice()),
    ] {
        let id = Uuid::new_v4();
        begin(&mut wire, id, &target, baseline, declared);
        upload(&mut wire, sent);
        assert!(
            matches!(finish(&mut wire, id), ClientResponse::Error { code, .. } if code == "StreamedSaveFailed")
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"baseline");
    }
    let id = Uuid::new_v4();
    begin(
        &mut wire,
        id,
        &target,
        Baseline::Version(Version::of(b"stale")),
        &candidate,
    );
    upload(&mut wire, &candidate);
    assert_eq!(finish(&mut wire, id), ClientResponse::File(Reply::Conflict));
    assert_eq!(std::fs::read(&file).unwrap(), b"baseline");

    let id = Uuid::new_v4();
    begin(&mut wire, id, &target, baseline, &candidate);
    upload(&mut wire, &candidate);
    assert_eq!(
        finish(&mut wire, id),
        ClientResponse::File(Reply::Saved(Version::of(&candidate)))
    );
    let mut saved = Vec::new();
    std::fs::File::open(&file)
        .unwrap()
        .read_to_end(&mut saved)
        .unwrap();
    assert_eq!(Version::of(&saved), Version::of(&candidate));
    drop(wire);
    assert_eq!(
        reconcile(&mut legacy, id),
        ClientResponse::File(Reply::Saved(Version::of(&candidate)))
    );
    assert_eq!(
        legacy
            .request(ClientRequest::File(
                lyrel_wire::file::Request::Acknowledge { id }
            ))
            .unwrap(),
        ClientResponse::File(Reply::Acknowledged)
    );
    assert_eq!(
        reconcile(&mut legacy, id),
        ClientResponse::File(Reply::Saved(Version::of(&candidate)))
    );
    legacy.request(ClientRequest::Shutdown).unwrap();
}
