//! Real SSH regression against a disposable Linux fixture (for example, Docker).
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use lyrel_protocol::daemon::protocol::{ClientMsg, DaemonMsg};
use lyrel_test_support::native_ssh::{NativeSshFixture, win_size};
use serde_json::{Value, json};

#[test]
#[ignore = "requires a disposable pinned Linux SSH fixture and LYREL_TEST_SSH_LOCAL_SERVER"]
fn managed_ssh_forward_returns_a_reachable_local_url() {
    let server = std::env::var_os("LYREL_TEST_SSH_LOCAL_SERVER").expect("local lyrel-server path");
    let fixture = NativeSshFixture::start(Path::new(&server));
    let spec = fixture.spec();
    std::fs::write(
        fixture.local_config_dir().join("servers.json"),
        json!({"ssh_profiles": [{
            "name": "fixture", "host": spec.host, "port": spec.port, "user": spec.user,
            "auth": "public-key", "identity_files": spec.identity_files, "verify_host_keys": true,
        }]})
        .to_string(),
    )
    .unwrap();
    let cli = |args: &[&str]| -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_lyrel"))
            .env("LYREL_CONFIG_DIR", fixture.local_config_dir())
            .env("LYREL_DATA_DIR", fixture.local_config_dir())
            .env_remove("LYREL_CONTROL_SOCK")
            .env_remove("LYREL_PANE")
            .env_remove("LYREL_WS")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "lyrel {args:?}: {}",
            String::from_utf8_lossy(&output.stderr),
        );
        serde_json::from_slice(&output.stdout).unwrap()
    };
    let connected = cli(&["machine", "connect", "fixture"]);
    let machine = connected["key"].as_str().unwrap();
    let routes = cli(&["machine", "ls"]);
    assert!(
        routes["machines"]
            .as_array()
            .unwrap()
            .iter()
            .any(|route| { route["key"] == machine && route["connected"] == true }),
        "a headless machine link must survive the connect command: {routes}"
    );

    // Keep the requested port busy locally. Both commands must return the
    // actual fallback listener and reach the Linux server through it.
    let occupied = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = occupied.local_addr().unwrap().port();
    let host = fixture.connect_control();
    let shell = fixture.install_script(
        &host,
        "forward.mjs",
        br#"import { createServer } from 'node:http';
createServer((req, res) => res.end(`ssh ${req.url}`))
  .listen(Number(process.argv[2]), '127.0.0.1', () => console.log('HTTP_READY'));
"#,
        vec![port.to_string()],
    );
    let (mut stream, _) = fixture.connect_pane();
    ClientMsg::Spawn {
        cwd: None,
        size: win_size(),
        shell: Some(shell),
        owner: None,
        workspace: None,
        restore: None,
        allow_remote_clipboard_write: false,
        await_claim: false,
    }
    .encode(&mut stream)
    .unwrap();
    let mut output = Vec::new();
    while !output
        .windows(b"HTTP_READY".len())
        .any(|w| w == b"HTTP_READY")
    {
        match DaemonMsg::read(&mut stream).unwrap() {
            DaemonMsg::Spawned { pane_id } => fixture.track_pane(pane_id),
            DaemonMsg::Output(bytes) | DaemonMsg::Snapshot(bytes) => output.extend(bytes),
            DaemonMsg::Exited { .. } | DaemonMsg::Error(_) => {
                panic!("HTTP fixture failed: {output:?}")
            }
            _ => {}
        }
    }

    let ws = cli(&["-m", machine, "new", fixture.remote_home()]);
    let workspace = ws["id"].as_str().unwrap();
    fixture.track_workspace(workspace.parse().unwrap());
    let pane = ws["pane"].as_u64().unwrap();
    fixture.track_pane(pane);
    let path = "/callback?fixture=578";
    let url = format!("http://localhost:{port}{path}");
    let pane = pane.to_string();
    let [share, open] = ["share", "open"].map(|verb| {
        cli(&[
            "-m",
            machine,
            "forward",
            verb,
            "--url-only",
            "--pane",
            &pane,
            &url,
        ])
    });
    for result in [&share, &open] {
        let local = result["local_port"].as_u64().unwrap().try_into().unwrap();
        assert_eq!(result["forwarded"], true, "{result}");
        assert_ne!(local, port);
        assert_eq!(result["url"], format!("http://127.0.0.1:{local}{path}"));
        let mut http = TcpStream::connect(("127.0.0.1", local)).unwrap();
        http.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(http, "GET {path} HTTP/1.0\r\n\r\n").unwrap();
        let mut response = String::new();
        http.read_to_string(&mut response).unwrap();
        assert!(
            response.ends_with(&format!("\r\n\r\nssh {path}")),
            "{response}"
        );
    }
    assert_eq!(share["local_port"], open["local_port"]);
    cli(&["-m", machine, "ws", "rm", workspace]);
    let local = share["local_port"].as_u64().unwrap().try_into().unwrap();
    assert_eq!(
        TcpStream::connect(("127.0.0.1", local)).unwrap_err().kind(),
        std::io::ErrorKind::ConnectionRefused,
        "removing the workspace must release the local listener"
    );
    let disconnected = cli(&["machine", "disconnect", machine]);
    assert_eq!(disconnected["connected"], false);
}
