//! Self-describing read-only `~/.config/lyrel/runtime-api/` generator:
//! - `methods.openrpc.json` (OpenRPC 1.3.2 generated from `methods::METHODS`)
//! - `layout.schema.json` (JSON Schema generated from `layout::layout_json_schema()`)
//! - `plugin.d.luau` (Luau `--!strict` type definitions for `host.luau` & `window.luau`)

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::layout::layout_json_schema;
use crate::methods::METHODS;
use crate::push;

/// Subdirectory under `<config_dir>` containing generated read-only schemas.
pub const RUNTIME_API_DIR_NAME: &str = "runtime-api";

/// OpenRPC 1.3.2 method catalog filename.
pub const METHODS_OPENRPC_FILE: &str = "methods.openrpc.json";

/// Declarative shell layout JSON Schema filename.
pub const LAYOUT_SCHEMA_FILE: &str = "layout.schema.json";

/// Luau `--!strict` plugin API declaration filename.
pub const PLUGIN_TYPES_FILE: &str = "plugin.d.luau";

/// Paths written by [`write_runtime_api_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimeApiArtifacts {
    pub dir: PathBuf,
    pub openrpc_path: PathBuf,
    pub layout_schema_path: PathBuf,
    pub plugin_types_path: PathBuf,
}

/// Generate the OpenRPC 1.3.2 specification document from `methods::METHODS`.
pub fn methods_openrpc_json() -> Value {
    let methods: Vec<Value> = METHODS
        .iter()
        .map(|entry| {
            let desc = entry.to_descriptor();
            json!({
                "name": desc.name,
                "summary": desc.summary,
                "paramStructure": "by-name",
                "params": [{
                    "name": "params",
                    "required": true,
                    "schema": desc.params_schema,
                }],
                "result": {
                    "name": "result",
                    "schema": desc.result_schema,
                },
                "x-lyrel-capabilities": desc.capabilities,
                "x-lyrel-permissions": desc.permissions,
                "x-lyrel-idempotency": desc.idempotency,
            })
        })
        .collect();

    json!({
        "openrpc": "1.3.2",
        "info": {
            "title": "Lyrel Next Runtime API",
            "version": format!("v{}", push::VERSION),
            "description": "Auto-generated read-only OpenRPC specification derived from lyrel-wire::methods::METHODS."
        },
        "methods": methods,
    })
}

/// Luau `--!strict` type definitions for Dual-Half plugins (`host.luau` and `window.luau`).
pub fn plugin_d_luau() -> &'static str {
    r#"--!strict
-- Auto-generated read-only Lyrel Dual-Half Luau Plugin API definitions.
-- Do not edit by hand; regenerated automatically by Lyrel.

export type HostBlockSpec = {
    kind: string,
    title: string,
    payload: { [string]: any },
}

export type CommandLensContext = {
    cmdline: string,
    output: string,
    exit_code: number?,
}

export type CommandLensCard = {
    title: string,
    summary: string,
    lines: { string }?,
}

export type CommandLensSpec = {
    id: string,
    match_prefix: string,
    render: (ctx: CommandLensContext) -> CommandLensCard?,
}

export type HostFsApi = {
    read: (path: string) -> string,
    write: (path: string, content: string) -> (),
}

export type HostNetApi = {
    fetch: (host: string, path: string) -> string,
}

export type HostProcessApi = {
    exec: (cmd: string, args: { string }) -> string,
}

export type HostLyrelApi = {
    emit_block: (spec: HostBlockSpec) -> (),
    register_lens: (spec: CommandLensSpec) -> (),
    fs: HostFsApi,
    net: HostNetApi,
    process: HostProcessApi,
}

export type WindowRpc = {
    call: (method: string, params: { [string]: any }?) -> any,
}

export type WindowPanelRender = {
    title: string,
    body: string,
}

export type WindowLyrelApi = {
    rpc: WindowRpc,
}

export type HostPluginModule = {
    init: (() -> ())?,
}

export type WindowPluginModule = {
    render_panel: (() -> WindowPanelRender)?,
    format: ((text: string) -> string)?,
}
"#
}

/// Auto-generate read-only `<config_dir>/runtime-api/` containing
/// `methods.openrpc.json`, `layout.schema.json`, and `plugin.d.luau` without
/// touching any user configuration files outside `runtime-api/`.
pub fn write_runtime_api_dir(config_dir: &Path) -> io::Result<RuntimeApiArtifacts> {
    let api_dir = config_dir.join(RUNTIME_API_DIR_NAME);
    fs::create_dir_all(&api_dir)?;

    let openrpc_path = api_dir.join(METHODS_OPENRPC_FILE);
    let layout_schema_path = api_dir.join(LAYOUT_SCHEMA_FILE);
    let plugin_types_path = api_dir.join(PLUGIN_TYPES_FILE);

    let openrpc_str = serde_json::to_string_pretty(&methods_openrpc_json())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let layout_str = serde_json::to_string_pretty(&layout_json_schema())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    write_readonly_file(&openrpc_path, openrpc_str.as_bytes())?;
    write_readonly_file(&layout_schema_path, layout_str.as_bytes())?;
    write_readonly_file(&plugin_types_path, plugin_d_luau().as_bytes())?;

    Ok(RuntimeApiArtifacts {
        dir: api_dir,
        openrpc_path,
        layout_schema_path,
        plugin_types_path,
    })
}

fn write_readonly_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if path.exists() {
        let mut perms = fs::metadata(path)?.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;
        }
    }
    fs::write(path, bytes)?;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(true);
    fs::set_permissions(path, perms)?;
    Ok(())
}
