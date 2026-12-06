use std::process::Command;

use lyrel_wire::layout::ShellLayout;
use serde_json::Value;

fn lyrel_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_lyrel"))
}

#[test]
fn layout_check_valid_file_exits_zero_in_human_and_json_modes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("valid.json");
    let json = serde_json::to_string_pretty(&ShellLayout::builtin_default()).unwrap();
    std::fs::write(&file, json).expect("write valid layout");

    let human = lyrel_bin()
        .args(["layout", "check"])
        .arg(&file)
        .output()
        .expect("run lyrel layout check");
    assert!(
        human.status.success(),
        "expected exit 0, got {:?}; stderr={}",
        human.status.code(),
        String::from_utf8_lossy(&human.stderr)
    );
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("OK"), "human stdout: {stdout}");
    assert!(stdout.contains("default"), "human stdout: {stdout}");

    let json_out = lyrel_bin()
        .args(["--json", "layout", "check"])
        .arg(&file)
        .output()
        .expect("run lyrel --json layout check");
    assert!(json_out.status.success());
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("parse JSON output");
    assert_eq!(parsed["valid"], true);
    assert_eq!(parsed["layout_name"], "default");
    assert_eq!(parsed["schema_version"], 1);
    assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 0);
}

#[test]
fn layout_check_invalid_file_exits_nonzero_with_structured_diagnostics() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("broken.json");
    std::fs::write(
        &file,
        r#"{
            "schema_version": 1,
            "name": "broken",
            "regions": {
                "mystery": { "visible": true, "slots": [] },
                "canvas": { "visible": false, "slots": [] }
            }
        }"#,
    )
    .expect("write broken layout");

    let human = lyrel_bin()
        .args(["layout", "check"])
        .arg(&file)
        .output()
        .expect("run lyrel layout check");
    assert!(
        !human.status.success(),
        "expected non-zero exit for invalid layout"
    );
    let human_stdout = String::from_utf8_lossy(&human.stdout);
    assert!(
        human_stdout.contains("E_UNKNOWN_REGION"),
        "human stdout: {human_stdout}"
    );
    assert!(
        human_stdout.contains("E_CANVAS_HIDDEN"),
        "human stdout: {human_stdout}"
    );

    let json_out = lyrel_bin()
        .args(["--json", "layout", "check"])
        .arg(&file)
        .output()
        .expect("run lyrel --json layout check");
    assert!(!json_out.status.success());
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("parse JSON output");
    assert_eq!(parsed["valid"], false);
    let codes: Vec<&str> = parsed["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["code"].as_str())
        .collect();
    assert!(codes.contains(&"E_UNKNOWN_REGION"), "codes: {codes:?}");
    assert!(codes.contains(&"E_CANVAS_HIDDEN"), "codes: {codes:?}");
}

#[test]
fn layout_check_missing_file_exits_nonzero_with_diagnostic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let missing = dir.path().join("does-not-exist.json");

    let json_out = lyrel_bin()
        .args(["--json", "layout", "check"])
        .arg(&missing)
        .output()
        .expect("run lyrel --json layout check on missing file");
    assert!(!json_out.status.success());
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("parse JSON output");
    assert_eq!(parsed["valid"], false);
    assert_eq!(parsed["diagnostics"][0]["code"], "E_IO");
}
