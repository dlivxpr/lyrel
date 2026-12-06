use std::fs;
use std::process::Command;

fn lyrel_bin() -> &'static str {
    env!("CARGO_BIN_EXE_lyrel")
}

#[test]
fn cli_plugin_check_validates_strict_plugin_and_rejects_broken_plugin_offline() {
    let dir = tempfile::tempdir().unwrap();
    let valid_dir = dir.path().join("valid-plugin");
    fs::create_dir_all(&valid_dir).unwrap();
    fs::write(
        valid_dir.join("plugin.toml"),
        r#"
id = "valid-plugin"
name = "Valid Plugin"
version = "1.0.0"
api_version = 1

[capabilities]
host_blocks = true
window_panels = true
"#,
    )
    .unwrap();
    fs::write(
        valid_dir.join("host.luau"),
        "--!strict\nlocal M = {}\nfunction M.init(): () end\nreturn M\n",
    )
    .unwrap();
    fs::write(
        valid_dir.join("window.luau"),
        "--!strict\nlocal M = {}\nfunction M.render_panel(): { title: string, body: string } return { title = \"T\", body = \"B\" } end\nreturn M\n",
    )
    .unwrap();

    let out = Command::new(lyrel_bin())
        .args(["--json", "plugin", "check"])
        .arg(&valid_dir)
        .output()
        .expect("run lyrel plugin check");
    assert!(
        out.status.success(),
        "valid plugin must exit 0, stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["valid"], true);
    assert_eq!(val["plugin_id"], "valid-plugin");

    // Broken plugin: missing --!strict + window direct I/O
    let bad_dir = dir.path().join("bad-plugin");
    fs::create_dir_all(&bad_dir).unwrap();
    fs::write(
        bad_dir.join("plugin.toml"),
        "id = \"bad-plugin\"\nname = \"Bad\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        bad_dir.join("window.luau"),
        "local M = {}\nfunction M.render() return lyrel.fs.read(\"/etc/passwd\") end\nreturn M\n",
    )
    .unwrap();

    let bad_out = Command::new(lyrel_bin())
        .args(["--json", "plugin", "check"])
        .arg(&bad_dir)
        .output()
        .expect("run lyrel plugin check on invalid plugin");
    assert!(
        !bad_out.status.success(),
        "invalid plugin must exit non-zero"
    );
    let bad_val: serde_json::Value = serde_json::from_slice(&bad_out.stdout).unwrap();
    assert_eq!(bad_val["valid"], false);
    let diags = bad_val["diagnostics"].as_array().unwrap();
    assert!(diags.iter().any(|d| d["code"] == "E_STRICT_MISSING"));
    assert!(diags.iter().any(|d| d["code"] == "E_WINDOW_FORBIDDEN_IO"));
}

#[test]
fn cli_api_export_writes_readonly_runtime_api_and_shot_renders_deterministic_png() {
    let dir = tempfile::tempdir().unwrap();
    let user_cfg = dir.path().join("config.json");
    fs::write(&user_cfg, "{\"keep\": true}").unwrap();

    let export_out = Command::new(lyrel_bin())
        .args(["--json", "api", "export", "--out"])
        .arg(dir.path())
        .output()
        .expect("run lyrel api export");
    assert!(export_out.status.success());
    let api_dir = dir.path().join("runtime-api");
    for name in ["methods.openrpc.json", "layout.schema.json", "plugin.d.luau"] {
        let p = api_dir.join(name);
        assert!(p.is_file(), "missing {}", p.display());
        assert!(fs::metadata(&p).unwrap().permissions().readonly());
    }
    assert_eq!(fs::read_to_string(&user_cfg).unwrap(), "{\"keep\": true}");

    // Deterministic PNG screenshot capture.
    let shot1 = dir.path().join("shot1.png");
    let shot2 = dir.path().join("shot2.png");
    for target in [&shot1, &shot2] {
        let out = Command::new(lyrel_bin())
            .args([
                "--json",
                "shot",
                "--layout",
                "default",
                "--width",
                "640",
                "--height",
                "360",
                "--out",
            ])
            .arg(target)
            .arg("--config-dir")
            .arg(dir.path())
            .output()
            .expect("run lyrel shot");
        assert!(
            out.status.success(),
            "lyrel shot failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(meta["width"], 640);
        assert_eq!(meta["height"], 360);
        assert_eq!(meta["deterministic"], true);
    }

    let bytes1 = fs::read(&shot1).unwrap();
    let bytes2 = fs::read(&shot2).unwrap();
    assert_eq!(
        &bytes1[..8],
        &[137, 80, 78, 71, 13, 10, 26, 10],
        "must have valid PNG signature"
    );
    assert_eq!(&bytes1[12..16], b"IHDR");
    assert_eq!(u32::from_be_bytes(bytes1[16..20].try_into().unwrap()), 640);
    assert_eq!(u32::from_be_bytes(bytes1[20..24].try_into().unwrap()), 360);
    assert_eq!(
        bytes1, bytes2,
        "two runs of lyrel shot on the same layout must be byte-for-byte deterministic"
    );
}
