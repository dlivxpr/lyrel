use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use lyrel_luau::window::{FrameBudget, WindowPluginHost, WindowPluginStatus, WindowRpcHandler};
use serde_json::{Value, json};

#[test]
fn window_plugin_has_zero_direct_io_and_uses_capability_gated_rpc_only() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let pdir = plugins_dir.path().join("status-badge");
    fs::create_dir_all(&pdir).unwrap();
    fs::write(
        pdir.join("plugin.toml"),
        r#"
id = "status-badge"
name = "Status Badge"
version = "1.0.0"
api_version = 1

[capabilities]
window_panels = true
rpc_methods = ["workspace.summary"]
"#,
    )
    .unwrap();
    fs::write(
        pdir.join("window.luau"),
        r#"--!strict
local M = {}

function M.check_no_io(): boolean
    return io == nil
        and os == nil
        and lyrel.fs == nil
        and lyrel.net == nil
        and lyrel.process == nil
end

function M.render_panel(): { title: string, body: string }
    local summary = lyrel.rpc.call("workspace.summary", { include_counts = true })
    return {
        title = "Badge",
        body = "blocks=" .. tostring(summary.blocks),
    }
end

function M.call_forbidden_rpc(): any
    return lyrel.rpc.call("terminal.inject", { text = "rm -rf /" })
end

function M.format(text: string): string
    return "[" .. string.upper(text) .. "]"
end

return M
"#,
    )
    .unwrap();

    let rpc: WindowRpcHandler = Arc::new(|plugin_id, method, params| {
        assert_eq!(plugin_id, "status-badge");
        assert_eq!(method, "workspace.summary");
        assert_eq!(params["include_counts"], true);
        Ok(json!({ "blocks": 7 }))
    });

    let mut host = WindowPluginHost::load_from_dir(plugins_dir.path(), Some(rpc));
    assert_eq!(
        host.status("status-badge"),
        Some(WindowPluginStatus::Active)
    );

    let mut budget = FrameBudget::with_budgets(Duration::from_secs(2), Duration::from_secs(1));
    let no_io = host
        .call_json("status-badge", "check_no_io", Value::Null, &mut budget)
        .expect("check_no_io should succeed");
    assert_eq!(no_io, json!(true), "window.luau must have zero direct I/O");

    let panel = host
        .render_panel("status-badge", &mut budget)
        .expect("render_panel should succeed via RPC");
    assert_eq!(panel.title, "Badge");
    assert_eq!(panel.body, "blocks=7");

    let err = host
        .call_json(
            "status-badge",
            "call_forbidden_rpc",
            Value::Null,
            &mut budget,
        )
        .expect_err("undeclared RPC method must be denied fail-closed");
    assert!(
        err.to_string().contains("denied"),
        "expected RPC denial, got: {err}"
    );

    let formatted = host
        .format_text("status-badge", "hello", &mut budget)
        .expect("short formatter input should succeed");
    assert_eq!(formatted, "[HELLO]");
}

#[test]
fn window_plugin_enforces_1kib_formatter_cap_and_pattern_backtracking_guard() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let pdir = plugins_dir.path().join("fmt-plugin");
    fs::create_dir_all(&pdir).unwrap();
    fs::write(
        pdir.join("plugin.toml"),
        "id = \"fmt-plugin\"\nname = \"Fmt\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        pdir.join("window.luau"),
        r#"--!strict
local M = {}

function M.format(text: string): string
    return text
end

function M.bad_pattern(): any
    return string.find("aaaaaaaaaaaaaaaaaaaaaaaa!", "a*a*a*a*a*b")
end

return M
"#,
    )
    .unwrap();

    let mut host = WindowPluginHost::load_from_dir(plugins_dir.path(), None);
    let mut budget = FrameBudget::with_budgets(Duration::from_secs(2), Duration::from_secs(1));

    // > 1 KiB input rejected immediately.
    let huge = "x".repeat(1025);
    let err = host
        .format_text("fmt-plugin", &huge, &mut budget)
        .expect_err("input > 1 KiB must be rejected");
    assert!(
        err.to_string().contains("1024"),
        "expected 1024-byte cap error, got: {err}"
    );

    // Pathological backtracking pattern rejected by string.find guard.
    let err = host
        .call_json("fmt-plugin", "bad_pattern", Value::Null, &mut budget)
        .expect_err("pathological backtracking pattern must be rejected");
    assert!(
        err.to_string().contains("backtracking"),
        "expected backtracking guard error, got: {err}"
    );
}

#[test]
fn window_plugin_enforces_2ms_callback_4ms_frame_16mib_oom_and_escape_hatch_unload() {
    let plugins_dir = tempfile::tempdir().unwrap();

    // Healthy plugin
    let ok_dir = plugins_dir.path().join("ok");
    fs::create_dir_all(&ok_dir).unwrap();
    fs::write(
        ok_dir.join("plugin.toml"),
        "id = \"ok\"\nname = \"OK\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        ok_dir.join("window.luau"),
        "--!strict\nlocal M = {}\nfunction M.ping(): string return \"ok\" end\nreturn M\n",
    )
    .unwrap();

    // Slow plugin (> 2 ms)
    let slow_dir = plugins_dir.path().join("slow");
    fs::create_dir_all(&slow_dir).unwrap();
    fs::write(
        slow_dir.join("plugin.toml"),
        "id = \"slow\"\nname = \"Slow\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        slow_dir.join("window.luau"),
        "--!strict\nlocal M = {}\nfunction M.spin(): () while true do end end\nreturn M\n",
    )
    .unwrap();

    // Memory bomb plugin (> 16 MiB)
    let oom_dir = plugins_dir.path().join("oom");
    fs::create_dir_all(&oom_dir).unwrap();
    fs::write(
        oom_dir.join("plugin.toml"),
        "id = \"oom\"\nname = \"OOM\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        oom_dir.join("window.luau"),
        "--!strict\nlocal M = {}\nfunction M.blow(): ()\n  local _s = string.rep(\"B\", 20 * 1024 * 1024)\nend\nreturn M\n",
    )
    .unwrap();

    let mut host = WindowPluginHost::load_from_dir(plugins_dir.path(), None);

    // 2 ms callback quota quarantines `slow` individually.
    let mut budget = FrameBudget::new();
    let start = Instant::now();
    let err = host
        .call_json("slow", "spin", Value::Null, &mut budget)
        .expect_err("infinite loop must hit 2 ms callback quota");
    assert!(start.elapsed() < Duration::from_millis(250));
    assert!(
        err.to_string().contains("quota") || err.to_string().contains("timeout"),
        "got: {err}"
    );
    assert!(matches!(
        host.status("slow"),
        Some(WindowPluginStatus::Quarantined { .. })
    ));

    // 16 MiB memory cap quarantines `oom` individually.
    let mut budget2 = FrameBudget::with_budgets(Duration::from_secs(2), Duration::from_secs(1));
    let err = host
        .call_json("oom", "blow", Value::Null, &mut budget2)
        .expect_err("memory bomb must hit 16 MiB cap");
    assert!(
        err.to_string().to_lowercase().contains("memory"),
        "got: {err}"
    );
    assert!(matches!(
        host.status("oom"),
        Some(WindowPluginStatus::Quarantined { .. })
    ));

    // Healthy sibling still works!
    let mut budget3 = FrameBudget::with_budgets(Duration::from_secs(2), Duration::from_secs(1));
    let res = host
        .call_json("ok", "ping", Value::Null, &mut budget3)
        .expect("healthy sibling must still run");
    assert_eq!(res, json!("ok"));

    // 4 ms total UI frame budget exhausted blocks further calls in that frame.
    let mut exhausted = FrameBudget::with_limit(Duration::from_millis(4));
    exhausted.record_spent(Duration::from_millis(4));
    let err = host
        .call_json("ok", "ping", Value::Null, &mut exhausted)
        .expect_err("exhausted 4 ms UI frame budget must reject further callbacks");
    assert!(err.to_string().contains("frame budget"), "got: {err}");

    // Escape hatch (`Ctrl+Alt+Shift+Esc`) cancels & unloads all window VMs immediately.
    host.cancel_and_unload_all();
    assert_eq!(host.active_count(), 0);
    assert_eq!(host.status("ok"), Some(WindowPluginStatus::Unloaded));
}

#[test]
fn window_plugin_interrupts_legal_four_quantifier_pattern_within_two_ms_budget() {
    // Regression (#650): a legal 4-quantifier pattern ("a*a*a*a*b" passes
    // `validate_safe_pattern`: 8 bytes, exactly 4 non-adjacent quantifiers)
    // on 1 KiB input triggers catastrophic backtracking that the fast
    // pre-reject layer cannot catch. Vendored Luau 0.663 checks
    // `interrupt(L, -1)` inside `lstrlib` matching recursion, so the armed
    // 2 ms callback budget must interrupt it: the plugin is quarantined and
    // the UI thread never freezes.
    let plugins_dir = tempfile::tempdir().unwrap();
    let pat_dir = plugins_dir.path().join("pattern-user");
    fs::create_dir_all(&pat_dir).unwrap();
    fs::write(
        pat_dir.join("plugin.toml"),
        "id = \"pattern-user\"\nname = \"Pattern User\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        pat_dir.join("window.luau"),
        r#"--!strict
local M = {}
function M.match_4q(input: string): any
    return string.find(input, "a*a*a*a*b")
end
return M
"#,
    )
    .unwrap();

    // Healthy sibling proving the UI thread stays responsive.
    let ok_dir = plugins_dir.path().join("ok");
    fs::create_dir_all(&ok_dir).unwrap();
    fs::write(
        ok_dir.join("plugin.toml"),
        "id = \"ok\"\nname = \"OK\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        ok_dir.join("window.luau"),
        "--!strict\nlocal M = {}\nfunction M.ping(): string return \"ok\" end\nreturn M\n",
    )
    .unwrap();

    let mut host = WindowPluginHost::load_from_dir(plugins_dir.path(), None);
    assert_eq!(
        host.status("pattern-user"),
        Some(WindowPluginStatus::Active)
    );

    let input = "a".repeat(1024);
    let mut budget = FrameBudget::new();
    let start = Instant::now();
    let err = host
        .call_json("pattern-user", "match_4q", json!(input), &mut budget)
        .expect_err("4-quantifier backtracking on 1 KiB input must be interrupted");
    let elapsed = start.elapsed();
    assert!(
        elapsed < Duration::from_millis(250),
        "UI thread must not freeze on pathological backtracking, took {elapsed:?}"
    );
    assert!(
        err.to_string().contains("quota") || err.to_string().contains("timeout"),
        "must be interrupted by the runtime budget (not a pre-rejection), got: {err}"
    );
    assert!(matches!(
        host.status("pattern-user"),
        Some(WindowPluginStatus::Quarantined { .. })
    ));

    // The UI thread is alive and healthy siblings still run.
    let mut budget2 = FrameBudget::with_budgets(Duration::from_secs(2), Duration::from_secs(1));
    let res = host
        .call_json("ok", "ping", Value::Null, &mut budget2)
        .expect("healthy sibling must still run");
    assert_eq!(res, json!("ok"));
}
