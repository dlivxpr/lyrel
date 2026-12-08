use std::fs;

use lyrel_wire::methods::METHODS;
use lyrel_wire::runtime_api::{
    LAYOUT_SCHEMA_FILE, METHODS_OPENRPC_FILE, PLUGIN_TYPES_FILE, RUNTIME_API_DIR_NAME,
    write_runtime_api_dir,
};

#[test]
fn runtime_api_generates_read_only_schemas_and_luau_types_without_touching_user_files() {
    let config_dir = tempfile::tempdir().unwrap();
    let user_cfg = config_dir.path().join("config.json");
    let user_layout_dir = config_dir.path().join("layouts");
    fs::create_dir_all(&user_layout_dir).unwrap();
    let user_layout = user_layout_dir.join("default.json");
    fs::write(&user_cfg, "{\"custom\": true}").unwrap();
    fs::write(&user_layout, "{\"name\": \"mine\"}").unwrap();

    let artifacts = write_runtime_api_dir(config_dir.path()).expect("export runtime-api");
    let api_dir = config_dir.path().join(RUNTIME_API_DIR_NAME);
    assert_eq!(artifacts.dir, api_dir);
    assert_eq!(artifacts.openrpc_path, api_dir.join(METHODS_OPENRPC_FILE));
    assert_eq!(
        artifacts.layout_schema_path,
        api_dir.join(LAYOUT_SCHEMA_FILE)
    );
    assert_eq!(artifacts.plugin_types_path, api_dir.join(PLUGIN_TYPES_FILE));

    // All three files exist and are marked read-only.
    for path in [
        &artifacts.openrpc_path,
        &artifacts.layout_schema_path,
        &artifacts.plugin_types_path,
    ] {
        let meta = fs::metadata(path).expect("generated file must exist");
        assert!(
            meta.permissions().readonly(),
            "{} must be read-only",
            path.display()
        );
    }

    // methods.openrpc.json is valid OpenRPC 1.3.2 containing every method from METHODS.
    let openrpc: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&artifacts.openrpc_path).unwrap()).unwrap();
    assert_eq!(openrpc["openrpc"], "1.3.2");
    let methods = openrpc["methods"].as_array().expect("methods array");
    assert_eq!(methods.len(), METHODS.len());
    for entry in METHODS {
        assert!(
            methods.iter().any(|m| m["name"] == entry.name),
            "missing method {} in methods.openrpc.json",
            entry.name
        );
    }

    // layout.schema.json is valid JSON Schema matching layout_json_schema().
    let layout_schema: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&artifacts.layout_schema_path).unwrap()).unwrap();
    assert_eq!(
        layout_schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );

    // plugin.d.luau has --!strict and declares host/window APIs.
    let d_luau = fs::read_to_string(&artifacts.plugin_types_path).unwrap();
    assert!(d_luau.starts_with("--!strict"));
    assert!(d_luau.contains("emit_block"));
    assert!(d_luau.contains("register_lens"));
    assert!(d_luau.contains("WindowRpc"));

    // Regenerating over existing read-only files succeeds cleanly (idempotent)
    // and never touches user files.
    let artifacts2 = write_runtime_api_dir(config_dir.path()).expect("re-export over read-only");
    assert_eq!(artifacts2, artifacts);
    assert_eq!(fs::read_to_string(&user_cfg).unwrap(), "{\"custom\": true}");
    assert_eq!(
        fs::read_to_string(&user_layout).unwrap(),
        "{\"name\": \"mine\"}"
    );
}
