mod agent_inbox_wait;
mod handover_and_lenses;
mod local_terminal;
mod luau_host_plugins;
mod managed_ssh_and_scopes;
mod native_ssh;
mod protocol_compat;
mod push_and_geometry;
mod state_bounds;
mod surface_and_patch_approval;
mod tsp_v1_interop;
mod workspace_and_api;

pub(crate) fn ensure_sibling_binaries() {
    static READY: std::sync::Once = std::sync::Once::new();
    READY.call_once(|| {
        let bin_dir = std::path::Path::new(env!("CARGO_BIN_EXE_lyrel-runtime"))
            .parent()
            .expect("runtime binary directory");
        let suffix = std::env::consts::EXE_SUFFIX;
        let holder = bin_dir.join(format!("lyrel-holder{suffix}"));
        let client = bin_dir.join(format!("lyrel-client{suffix}"));
        if holder.is_file() && client.is_file() {
            return;
        }
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .expect("workspace root");
        let status = std::process::Command::new(cargo)
            .current_dir(workspace_root)
            .args([
                "build",
                "--locked",
                "--bins",
                "-p",
                "lyrel-holder",
                "-p",
                "lyrel-client",
            ])
            .status()
            .expect("invoke cargo build for sibling test binaries");
        assert!(
            status.success(),
            "building lyrel-holder and lyrel-client failed"
        );
    });
}
