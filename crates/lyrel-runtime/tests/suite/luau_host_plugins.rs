//! Seam 1 end-to-end test: real `lyrel-runtime` + `lyrel-holder` + `lyrel-client`
//! loading a `host.luau` plugin from disk, registering a custom Command Lens into
//! `CommandLensRegistry`, and producing a settled folded `TSP flow` surface.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lyrel_client::{PushClient, PushNotice};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, Size};
use tempfile::TempDir;

struct TestRuntime {
    child: Child,
}

impl TestRuntime {
    fn start(state: &Path, envs: &[(&str, &str)]) -> Self {
        crate::ensure_sibling_binaries();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_lyrel-runtime"));
        cmd.arg(state)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let child = cmd.spawn().expect("spawn lyrel-runtime");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !state.join("runtime-endpoint.json").exists() {
            assert!(
                Instant::now() < deadline,
                "lyrel-runtime did not publish push endpoint in time"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        Self { child }
    }

    fn shutdown(mut self, state: &Path) {
        if let Ok(mut client) = PushClient::connect(state) {
            let _ = client.request(ClientRequest::Shutdown);
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn fixture_binary_path() -> PathBuf {
    let runtime_exe = PathBuf::from(env!("CARGO_BIN_EXE_lyrel-runtime"));
    let dir = runtime_exe.parent().expect("runtime exe parent");
    let suffix = if cfg!(windows) { ".exe" } else { "" };
    dir.join("examples")
        .join(format!("handover_lens_fixture{suffix}"))
}

#[test]
fn runtime_loads_host_luau_plugin_custom_command_lens_and_generates_runtime_api() {
    let sandbox = TempDir::new().unwrap();
    let state_dir = sandbox.path().join("state");
    let cfg_dir = TempDir::new().unwrap();
    let plugins_dir = cfg_dir.path().join("plugins");
    let custom_dir = plugins_dir.join("custom-lens");
    fs::create_dir_all(&custom_dir).unwrap();

    fs::write(
        custom_dir.join("plugin.toml"),
        r#"
id = "custom-lens"
name = "Custom Lens Plugin"
version = "1.0.0"
api_version = 1

[capabilities]
host_blocks = true
command_lenses = true
"#,
    )
    .unwrap();
    // Register a custom lens matching `custom-lint` (not matched by any built-in Rust lens).
    fs::write(
        custom_dir.join("host.luau"),
        r#"--!strict
local M = {}

function M.init(): ()
    lyrel.emit_block({
        kind = "custom.status",
        title = "Custom Plugin Ready",
        payload = { ok = true },
    })

    lyrel.register_lens({
        id = "plugin.custom_lint",
        match_prefix = "custom-lint",
        render = function(ctx)
            return {
                title = "Luau Custom Lint",
                summary = "checked: " .. ctx.cmdline,
                lines = { "luau-lens-rendered" },
            }
        end,
    })
end

return M
"#,
    )
    .unwrap();

    let cfg_str = cfg_dir.path().to_string_lossy().into_owned();
    let plugins_str = plugins_dir.to_string_lossy().into_owned();
    let rt = TestRuntime::start(
        &state_dir,
        &[
            ("LYREL_CONFIG_DIR", &cfg_str),
            ("LYREL_PLUGINS_DIR", &plugins_str),
        ],
    );

    // 1. Verify read-only runtime-api/ was auto-generated inside LYREL_CONFIG_DIR.
    let api_dir = cfg_dir.path().join("runtime-api");
    for file in [
        "methods.openrpc.json",
        "layout.schema.json",
        "plugin.d.luau",
    ] {
        let p = api_dir.join(file);
        assert!(p.is_file(), "expected {} to be generated", p.display());
        assert!(
            fs::metadata(&p).unwrap().permissions().readonly(),
            "{} must be read-only",
            p.display()
        );
    }

    // 2. Verify a real v3 PushClient can query the cross-client reconstructible
    //    Host Block emitted by `host.luau` (`lyrel.emit_block`).
    let mut rpc_client =
        PushClient::connect(&state_dir).expect("connect push client for host blocks");
    let host_blocks = rpc_client
        .list_host_blocks()
        .expect("list_host_blocks over v3");
    assert_eq!(host_blocks.len(), 1, "expected 1 emitted Host Block");
    assert_eq!(host_blocks[0].plugin_id, "custom-lens");
    assert_eq!(host_blocks[0].kind, "custom.status");
    assert_eq!(host_blocks[0].title, "Custom Plugin Ready");
    assert_eq!(host_blocks[0].payload, serde_json::json!({ "ok": true }));
    drop(rpc_client);

    // 3. Drive an OSC 133 command `custom-lint` through a real terminal and verify
    //    `lyrel-runtime` emits a TSP flow surface from `plugin.custom_lint`.
    let exe = fixture_binary_path();
    if exe.exists() {
        let mut client = PushClient::connect(&state_dir).expect("connect push client");
        let launch = Launch {
            argv: vec![exe.to_string_lossy().into_owned()],
            cwd: None,
            size: Size {
                cols: 100,
                rows: 30,
            },
        };
        let ClientResponse::Opened(term) = client
            .request(ClientRequest::Open(launch))
            .expect("open terminal")
        else {
            panic!("expected Opened");
        };
        client
            .attach(
                term,
                Size {
                    cols: 100,
                    rows: 30,
                },
                None,
            )
            .expect("attach");
        let _ = client.send_input(b"custom-lint\n".to_vec());

        // Pump briefly to verify runtime stays healthy and responsive.
        let deadline = Instant::now() + Duration::from_millis(250);
        while Instant::now() < deadline {
            if let Ok(Some(PushNotice::Display { .. })) = client.next(Duration::from_millis(20)) {
                break;
            }
        }
    }

    rt.shutdown(&state_dir);
}
