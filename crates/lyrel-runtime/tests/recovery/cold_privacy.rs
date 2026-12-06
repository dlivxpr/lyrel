use super::*;

#[test]
fn memory_only_content_stays_off_disk_during_handover() {
    let state = fixture_state();
    let mut source = Runtime::start(state.path());
    let (mut client, terminal, pid) = open_fixture(state.path(), false);
    input(&mut client, "private\n");
    wait_visible(&mut client, |c| c.text().contains("privacy-ready"));
    let mut control = await_client(state.path());
    control.attach(terminal, WIDE).unwrap();
    let pixels = control
        .resource(lyrel_wire::terminal::ResourceId::Kitty(609))
        .unwrap();
    assert!(
        matches!(pixels, lyrel_wire::terminal::ResourceContent::Pixels { bytes, .. } if bytes.starts_with(b"image-privacy-609"))
    );
    let image = *client.resources().images.first().expect("image generation");
    assert!(client.start_image(image).unwrap());
    let until = Instant::now() + Duration::from_secs(8);
    loop {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Image {
                image: received,
                outcome,
            }) => {
                assert_eq!(received, image);
                assert!(
                    matches!(outcome.unwrap(), lyrel_wire::terminal::ResourceContent::Pixels { bytes, .. } if bytes.starts_with(b"image-privacy-609"))
                );
                break;
            }
            Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
        assert!(Instant::now() < until, "image transfer timed out");
    }
    assert_private_files(state.path());
    assert!(
        client
            .request(ClientRequest::Hibernate(launch()))
            .unwrap_err()
            .to_string()
            .contains("MemoryOnlyHistory")
    );
    assert!(matches!(
        client.request(ClientRequest::Handover).unwrap(),
        ClientResponse::Transferred { .. }
    ));
    source.wait();
    assert_private_files(state.path());
    let mut target = Runtime::start(state.path());
    let mut control = await_client(state.path());
    control.attach(terminal, WIDE).unwrap();
    assert_eq!(control.screen().unwrap().process, Process::Running { pid });
    assert!(control.text().contains("text-privacy-609-KVF4H9JD"));
    assert!(
        control
            .resource(lyrel_wire::terminal::ResourceId::Kitty(609))
            .is_ok()
    );
    control.request(ClientRequest::TakeControl).unwrap();
    control
        .request(ClientRequest::Input(b"surface\n".to_vec()))
        .unwrap();
    await_text(&mut control, "surface-ready");
    assert!(
        matches!(control.request(ClientRequest::Handover).unwrap(), ClientResponse::HandoverBlocked { blockers } if blockers.iter().any(|issue| issue.reason == lyrel_wire::terminal::RecoveryReason::MissingSurface))
    );
    assert_private_files(state.path());
    control.request(ClientRequest::Shutdown).unwrap();
    target.wait();
    assert_private_files(state.path());
    println!(
        "memory-only text + decoded image, streamed image transfer, live handover checkpoint, blocked surface, hibernation refused"
    );
}

fn assert_private_files(root: &Path) {
    for file in std::fs::read_dir(root).unwrap() {
        let file = file.unwrap();
        let path = file.path();
        if path.is_dir() {
            assert_private_files(&path);
            continue;
        }
        let name = file.file_name();
        let name = name.to_string_lossy();
        assert!(
            !name.starts_with("terminal-checkpoint-")
                && !name.starts_with("terminal-hibernation-")
                && !name.starts_with("terminal-cold-"),
            "unexpected terminal artifact {name}"
        );
        let data = std::fs::read(&path).unwrap();
        for marker in [
            "privacy-609",
            "aW1hZ2UtcHJpdmFjeS02MDktS1ZGNEg5SkQ",
            "KVF4H9JD",
        ] {
            assert!(
                !data
                    .windows(marker.len())
                    .any(|bytes| bytes == marker.as_bytes()),
                "private marker leaked in {name}"
            );
        }
    }
}
