use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::mpsc;
use std::time::Duration;

use lyrel_protocol::client::ControlClient;
use lyrel_protocol::core::web::extract_loopback_callbacks;
use lyrel_protocol::daemon::control::{ControlEvent, ControlHello};

use super::Daemon;

pub fn forward_open_share_browser_handoff_and_oauth_callback_e2e(daemon: &Daemon) {
    // Create a workspace and its initial live pane.
    let created = daemon.run_json(&["new"]);
    let pane = created["pane"]
        .as_u64()
        .expect("lyrel new --json reports initial pane id");
    let pane_arg = format!("%{pane}");

    // 1. `lyrel forward share` prints the reachable URL and never opens a browser.
    let share_out = daemon.run_ok(&[
        "forward",
        "share",
        "3000",
        "--pane",
        &pane_arg,
        "--url-only",
    ]);
    assert_eq!(share_out.trim(), "http://localhost:3000");

    let share_json = daemon.run_json(&["forward", "share", "3000", "--pane", &pane_arg]);
    assert_eq!(share_json["url"], "http://localhost:3000");
    assert_eq!(share_json["opened"], false);

    // 2. `lyrel forward open --url-only` works headlessly with no desktop attached.
    let url_only = daemon.run_json(&[
        "forward",
        "open",
        "http://localhost:5173/app",
        "--pane",
        &pane_arg,
        "--url-only",
    ]);
    assert_eq!(url_only["url"], "http://localhost:5173/app");
    assert_eq!(url_only["url_only"], true);
    assert_eq!(url_only["opened"], false);

    // 3. Without any attached desktop client, `forward open` exits 1 with `no_client`.
    let no_client = daemon.run(&[
        "forward",
        "open",
        "https://example.com/docs",
        "--pane",
        &pane_arg,
        "--json",
    ]);
    assert_eq!(no_client.status.code(), Some(1));
    let no_client_json: serde_json::Value =
        serde_json::from_slice(&no_client.stdout).expect("no_client JSON");
    assert_eq!(no_client_json["opened"], false);
    assert_eq!(no_client_json["reason"], "no_client");

    // 4. Attach two desktop clients (neither claiming the workspace) -> ambiguous (exit 2).
    let endpoint = daemon.control_endpoint();
    let desktop_a = ControlClient::connect_at(
        &endpoint,
        &ControlHello::host_rpc("tok-macbook", "macbook").with_browser_handoff(),
    )
    .expect("attach desktop A");
    let desktop_b = ControlClient::connect_at(
        &endpoint,
        &ControlHello::host_rpc("tok-thinkpad", "thinkpad").with_browser_handoff(),
    )
    .expect("attach desktop B");

    let ambig = daemon.run(&[
        "forward",
        "open",
        "https://example.com/ambig",
        "--pane",
        &pane_arg,
        "--json",
    ]);
    assert_eq!(
        ambig.status.code(),
        Some(2),
        "multiple attached desktops must exit 2: {}",
        String::from_utf8_lossy(&ambig.stdout)
    );
    let ambig_json: serde_json::Value =
        serde_json::from_slice(&ambig.stdout).expect("ambiguous clients JSON");
    assert_eq!(ambig_json["ambiguous"], true);
    assert_eq!(ambig_json["reason"], "multiple_clients");
    assert_eq!(ambig_json["opened"], false);
    assert_eq!(ambig_json["clients"].as_array().unwrap().len(), 2);

    // 5. End-to-end OAuth redirect flow:
    //    - A local callback server listens on 127.0.0.1:<cb_port>.
    //    - A mock third-party authorization server listens on 127.0.0.1:<auth_port>
    //      and redirects (HTTP 302) to the `redirect_uri` localhost callback with `code=OAUTH_OK_573`.
    //    - `lyrel forward open <auth_url> --client thinkpad` delivers ControlEvent::BrowserOpen
    //      to Desktop B; Desktop B inspects the callback, follows the 302 redirect, and the
    //      callback server receives `code=OAUTH_OK_573`.
    let callback_listener = TcpListener::bind("127.0.0.1:0").expect("bind OAuth callback");
    let cb_port = callback_listener.local_addr().unwrap().port();
    let (cb_tx, cb_rx) = mpsc::channel::<String>();
    let cb_thread = std::thread::spawn(move || {
        let (mut stream, _) = callback_listener.accept().expect("accept callback");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 2048];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK");
        let _ = cb_tx.send(req);
    });

    let auth_listener = TcpListener::bind("127.0.0.1:0").expect("bind mock auth server");
    let auth_port = auth_listener.local_addr().unwrap().port();
    let redirect_target =
        format!("http://127.0.0.1:{cb_port}/callback?code=OAUTH_OK_573&state=xyz");
    let redirect_for_thread = redirect_target.clone();
    let auth_thread = std::thread::spawn(move || {
        let (mut stream, _) = auth_listener.accept().expect("accept auth request");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);
        let response = format!(
            "HTTP/1.1 302 Found\r\nLocation: {redirect_for_thread}\r\nContent-Length: 0\r\n\r\n"
        );
        let _ = stream.write_all(response.as_bytes());
    });

    let auth_url = format!(
        "http://127.0.0.1:{auth_port}/oauth/authorize?client_id=lyrel&redirect_uri=http%3A%2F%2Flocalhost%3A{cb_port}%2Fcallback&state=xyz"
    );
    let delivered = daemon.run_json(&[
        "forward", "open", &auth_url, "--pane", &pane_arg, "--client", "thinkpad",
    ]);
    assert_eq!(delivered["opened"], true);
    assert_eq!(delivered["client"]["hostname"], "thinkpad");

    // Receive ControlEvent::BrowserOpen on Desktop B.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let received_url = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for BrowserOpen event"
        );
        match desktop_b.next_event(remaining) {
            Some(ControlEvent::BrowserOpen {
                pane: ev_pane, url, ..
            }) => {
                assert_eq!(ev_pane, pane);
                break url;
            }
            Some(_) => continue,
            None => panic!("expected BrowserOpen event on desktop B before timeout"),
        }
    };
    assert_eq!(received_url, auth_url);

    // Desktop B extracts the localhost callback port from the authorization URL.
    let callbacks = extract_loopback_callbacks(&received_url);
    assert_eq!(callbacks.len(), 1);
    assert_eq!(callbacks[0].loopback.port, cb_port);

    // Simulate desktop browser following the authorization page and its 302 redirect to localhost callback.
    let mut auth_conn =
        std::net::TcpStream::connect(("127.0.0.1", auth_port)).expect("connect auth");
    auth_conn
        .write_all(
            format!(
                "GET /oauth/authorize?client_id=lyrel HTTP/1.1\r\nHost: 127.0.0.1:{auth_port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .expect("send auth request");
    let mut auth_resp = String::new();
    auth_conn
        .read_to_string(&mut auth_resp)
        .expect("read auth response");
    let location = auth_resp
        .lines()
        .find_map(|line| line.strip_prefix("Location: "))
        .map(str::trim)
        .expect("302 Location header");
    assert!(
        location.contains("code=OAUTH_OK_573"),
        "unexpected redirect: {location}"
    );

    // Follow the redirect to the localhost callback listener.
    let path_and_query = location
        .split_once(&format!(":{cb_port}"))
        .map(|(_, rest)| rest)
        .expect("callback path");
    let mut cb_conn =
        std::net::TcpStream::connect(("127.0.0.1", cb_port)).expect("connect callback");
    cb_conn
        .write_all(
            format!("GET {path_and_query} HTTP/1.1\r\nHost: localhost:{cb_port}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .expect("send callback request");
    let mut cb_resp = String::new();
    cb_conn
        .read_to_string(&mut cb_resp)
        .expect("read callback response");
    assert!(cb_resp.contains("200 OK"), "callback response: {cb_resp}");

    let received_callback = cb_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("callback server received redirect");
    assert!(
        received_callback.contains("GET /callback?code=OAUTH_OK_573&state=xyz"),
        "unexpected callback request: {received_callback}"
    );

    auth_thread.join().expect("auth thread");
    cb_thread.join().expect("callback thread");
    desktop_a.close();
    desktop_b.close();
}
