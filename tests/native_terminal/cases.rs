//! Native main-thread terminal verification cases backed by real
//! `lyrel-runtime + lyrel-holder` via `NextRuntimeProcess`.

use lyrel::NativeCase;
use lyrel_test_support::graphics_fixture::NextRuntimeProcess;
use lyrel_wire::terminal::{ClientRequest, ClientResponse};

pub(super) fn run_fixture() -> Option<std::process::ExitCode> {
    None
}

fn next_runtime_serves_live_push_v4(cx: &mut gpui_kit::TestAppContext) {
    cx.update(lyrel::init_native_terminal_test);
    let runtime = NextRuntimeProcess::start();
    let mut client = runtime.connect();
    let response = client
        .request(ClientRequest::List)
        .expect("List against live lyrel-runtime");
    assert!(matches!(response, ClientResponse::Listed(ref list) if list.is_empty()));
}

pub(super) fn native_cases() -> Vec<NativeCase> {
    vec![NativeCase {
        name: "next_runtime_serves_live_push_v4",
        run: next_runtime_serves_live_push_v4,
    }]
}
