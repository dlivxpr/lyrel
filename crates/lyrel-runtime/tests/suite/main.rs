mod agent_inbox_wait;
mod handover_and_lenses;
mod local_terminal;
mod luau_host_plugins;
mod managed_ssh_and_scopes;
mod native_ssh;
mod protocol_compat;
mod push_and_geometry;
mod sqlite_views;
mod state_bounds;
mod surface_and_patch_approval;
mod tsp_v1_interop;
mod workspace_and_api;

pub(crate) fn ensure_sibling_binaries() {
    lyrel_test_support::sibling_bins::ensure_sibling_bins(&["lyrel-holder", "lyrel-client"]);
}
