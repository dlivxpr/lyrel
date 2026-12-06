use std::fs;

use lyrel_luau::check::check_plugin_dir;
use lyrel_luau::manifest::{PLUGIN_API_VERSION, parse_manifest};

#[test]
fn manifest_capabilities_default_fail_closed() {
    let raw = r#"
id = "minimal"
name = "Minimal Plugin"
version = "0.1.0"
api_version = 1
"#;
    let manifest = parse_manifest(raw).expect("minimal manifest should parse");
    assert_eq!(manifest.id, "minimal");
    assert_eq!(manifest.api_version, PLUGIN_API_VERSION);
    assert!(!manifest.capabilities.host_blocks);
    assert!(!manifest.capabilities.command_lenses);
    assert!(!manifest.capabilities.window_panels);
    assert!(manifest.capabilities.fs_read.is_empty());
    assert!(manifest.capabilities.fs_write.is_empty());
    assert!(manifest.capabilities.network.is_empty());
    assert!(manifest.capabilities.process_exec.is_empty());
    assert!(manifest.capabilities.rpc_methods.is_empty());
}

#[test]
fn offline_plugin_check_accepts_valid_strict_dual_half_plugin() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "demo-dual"
name = "Demo Dual Plugin"
version = "1.0.0"
api_version = 1

[capabilities]
host_blocks = true
command_lenses = true
window_panels = true
rpc_methods = ["demo.status"]
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("host.luau"),
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.emit_block({ kind = "demo.card", title = "Demo", body = "ready" })
end
return M
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("window.luau"),
        r#"--!strict
local M = {}
function M.format(text: string): string
    return string.upper(text)
end
return M
"#,
    )
    .unwrap();

    let report = check_plugin_dir(dir.path());
    assert!(
        report.valid,
        "expected valid plugin, got diagnostics: {:?}",
        report.diagnostics
    );
    assert_eq!(report.plugin_id.as_deref(), Some("demo-dual"));
    assert!(report.has_host_script);
    assert!(report.has_window_script);
}

#[test]
fn offline_plugin_check_rejects_missing_strict_syntax_error_and_window_io() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "bad-plugin"
name = "Bad Plugin"
version = "0.1.0"
api_version = 1
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("host.luau"),
        r#"
local x = function( -- broken syntax
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("window.luau"),
        r#"--!strict
local M = {}
function M.render(): string
    return lyrel.fs.read("/etc/passwd")
end
return M
"#,
    )
    .unwrap();

    let report = check_plugin_dir(dir.path());
    assert!(!report.valid);
    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(
        codes.contains(&"E_STRICT_MISSING"),
        "expected E_STRICT_MISSING in {codes:?}"
    );
    assert!(
        codes.contains(&"E_LUAU_SYNTAX"),
        "expected E_LUAU_SYNTAX in {codes:?}"
    );
    assert!(
        codes.contains(&"E_WINDOW_FORBIDDEN_IO"),
        "expected E_WINDOW_FORBIDDEN_IO in {codes:?}"
    );
}

#[test]
fn check_plugin_dir_catches_strict_undeclared_globals_and_unannotated_params() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "strict-lint-test"
name = "Strict Lint Test"
version = "0.1.0"
api_version = 1

[capabilities]
window_panels = true
"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("window.luau"),
        r#"--!strict
local M = {}
function M.format(untyped_arg)
    leaked_global = 42
    return unknown_helper(untyped_arg)
end
return M
"#,
    )
    .unwrap();

    let report = check_plugin_dir(dir.path());
    assert!(!report.valid, "undeclared globals must fail strict check");
    let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert!(
        codes.contains(&"E_STRICT_UNDECLARED_GLOBAL"),
        "expected E_STRICT_UNDECLARED_GLOBAL in {codes:?}"
    );
    assert!(
        codes.contains(&"W_STRICT_MISSING_TYPE"),
        "expected W_STRICT_MISSING_TYPE in {codes:?}"
    );
}
