use std::io::{BufRead, Write};
use std::time::{Duration, Instant};

use base64::Engine as _;
use lyrel_client::PushClient;
use lyrel_client::PushNotice;
use lyrel_wire::terminal::{
    ClientRequest, ClientResponse, ImageRef, Launch, ResourceContent, Size,
};

use super::{Runtime, await_client, fixture_state, raw_input};

const VIEWPORT: Size = Size { cols: 40, rows: 8 };
const SIDE: usize = 256;

#[test]
#[ignore = "started by the image transport acceptance test"]
fn image_producer() {
    #[cfg(unix)]
    assert!(
        std::process::Command::new("stty")
            .args(["raw", "-echo"])
            .status()
            .unwrap()
            .success()
    );
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, SetConsoleMode, ENABLE_ECHO_INPUT, STD_INPUT_HANDLE,
        };
        // SAFETY: the test process owns its console input handle.
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) != 0 {
                SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT);
            }
        }
    }
    let mut output = std::io::stdout().lock();
    let render = |stdout: &mut std::io::StdoutLock<'_>, channel: u8| {
        let pixels = [channel, 0, 0, 255].repeat(SIDE * SIDE);
        let mut parts = pixels.chunks(768).peekable();
        let mut first = true;
        write!(stdout, "\x1b[2J\x1b[2;1H").unwrap();
        while let Some(part) = parts.next() {
            let more = u8::from(parts.peek().is_some());
            if first {
                write!(
                    stdout,
                    "\x1b_Ga=T,f=32,s={SIDE},v={SIDE},i=31,p=4,c=2,r=2,C=1,q=2,m={more};"
                )
                .unwrap();
                first = false;
            } else {
                write!(stdout, "\x1b_Gm={more};").unwrap();
            }
            write!(
                stdout,
                "{}\x1b\\",
                base64::engine::general_purpose::STANDARD.encode(part)
            )
            .unwrap();
        }
        write!(stdout, "\x1b[7;1Himage:{channel}").unwrap();
        stdout.flush().unwrap();
    };
    render(&mut output, 17);
    for input in std::io::stdin().lock().lines() {
        match input.unwrap().as_str() {
            "replace" => render(&mut output, 71),
            "quit" => return,
            other => {
                write!(output, "\x1b[8;1H{other}").unwrap();
                output.flush().unwrap();
            }
        }
    }
}

fn await_image(client: &mut PushClient, marker: &str, paint: bool) -> ImageRef {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(100)).unwrap() {
            Some(PushNotice::Display { .. }) => {
                if paint {
                    client.acknowledge_display().unwrap();
                }
                if client.text().contains(marker)
                    && let Some(image) = client.resources().images.first()
                {
                    return *image;
                }
            }
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
    }
    panic!("missing image at {marker}: {:?}", client.text());
}

fn download(client: &mut PushClient, image: ImageRef) -> anyhow::Result<ResourceContent> {
    assert!(client.start_image(image).unwrap());
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::Image {
                image: received,
                outcome,
            }) => {
                assert_eq!(received, image);
                return outcome;
            }
            Some(PushNotice::Display { .. }) => client.acknowledge_display().unwrap(),
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
    }
    panic!("image did not arrive");
}

fn wait_withdrawal(client: &mut PushClient, id: uuid::Uuid) {
    let deadline = Instant::now() + Duration::from_secs(4);
    while Instant::now() < deadline {
        match client.next(Duration::from_millis(50)).unwrap() {
            Some(PushNotice::MappingWithdrawn(lease)) if lease == id => return,
            Some(PushNotice::Event(event)) => client.acknowledge_event(event.cursor).unwrap(),
            _ => {}
        }
    }
    panic!("mapping lease was not withdrawn");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn streamed_images_keep_identity_and_mapping_leases_bound_stalled_observers() {
    let state = fixture_state();
    let mut runtime = Runtime(
        std::process::Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .arg(state.path())
            .env("LYREL_NEXT_EVENT_BYTES", "1048576")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut controller = await_client(state.path());
    let ClientResponse::Opened(terminal) = controller
        .request(ClientRequest::Open(Launch {
            argv: vec![
                std::env::current_exe().unwrap().display().to_string(),
                "--exact".into(),
                "image_transport::image_producer".into(),
                "--ignored".into(),
                "--nocapture".into(),
            ],
            cwd: None,
            size: VIEWPORT,
        }))
        .unwrap()
    else {
        panic!("failed to open image fixture");
    };
    controller.attach(terminal, VIEWPORT).unwrap();
    controller.request(ClientRequest::TakeControl).unwrap();
    let mut viewer = PushClient::connect(state.path()).unwrap();
    viewer.attach(terminal, VIEWPORT, None).unwrap();
    let original = await_image(&mut viewer, "image:17", true);
    let mut observer = PushClient::connect(state.path()).unwrap();
    observer.attach(terminal, VIEWPORT, None).unwrap();
    assert_eq!(await_image(&mut observer, "image:17", false), original);
    let offer = observer
        .offer_mapping(original)
        .unwrap()
        .expect("verified peer mapping");
    assert!(observer.offer_mapping(original).unwrap().is_none());
    wait_withdrawal(&mut observer, offer.id);
    assert!(observer.accept_mapping(offer).unwrap().is_none());
    raw_input(&mut controller, b"independent-redraw\n");
    assert_eq!(
        await_image(&mut viewer, "independent-redraw", true),
        original
    );
    let offer = observer.offer_mapping(original).unwrap().unwrap();
    let lease = offer.id;
    let image = observer
        .accept_mapping(offer)
        .unwrap()
        .expect("read-only mapped view");
    assert_eq!(&image.pixels()[..4], &[17, 0, 0, 255]);
    wait_withdrawal(&mut observer, lease);
    assert_eq!(&image.pixels()[..4], &[17, 0, 0, 255]);
    assert!(observer.offer_mapping(original).unwrap().is_none());
    observer.release_mapping(image).unwrap();
    assert!(observer.offer_mapping(original).unwrap().is_some());

    let original_pixels = ResourceContent::Pixels {
        width: SIDE,
        height: SIDE,
        channels: 4,
        bytes: [17, 0, 0, 255].repeat(SIDE * SIDE),
    };
    assert_eq!(download(&mut viewer, original).unwrap(), original_pixels);
    raw_input(&mut controller, b"replace\n");
    let replacement = await_image(&mut viewer, "image:71", true);
    assert_eq!(replacement.resource, original.resource);
    assert_ne!(replacement.generation, original.generation);
    assert!(download(&mut viewer, original).is_err());
    drop(viewer);
    let mut reconnected = PushClient::connect(state.path()).unwrap();
    assert!(download(&mut reconnected, replacement).is_err());
    reconnected.attach(terminal, VIEWPORT, None).unwrap();
    assert_eq!(await_image(&mut reconnected, "image:71", true), replacement);
    assert_eq!(
        download(&mut reconnected, replacement).unwrap(),
        ResourceContent::Pixels {
            width: SIDE,
            height: SIDE,
            channels: 4,
            bytes: [71, 0, 0, 255].repeat(SIDE * SIDE)
        }
    );
    controller.request(ClientRequest::Shutdown).unwrap();
    runtime.wait();
}
