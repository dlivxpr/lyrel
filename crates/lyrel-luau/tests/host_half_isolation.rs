use std::fs;
use std::time::{Duration, Instant};

use lyrel_luau::host::{HostLensContext, HostPluginPool, HostPluginStatus};

#[test]
fn host_plugin_emits_reconstructible_block_and_registers_custom_command_lens() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let pdir = plugins_dir.path().join("demo-host");
    fs::create_dir_all(&pdir).unwrap();
    fs::write(
        pdir.join("plugin.toml"),
        r#"
id = "demo-host"
name = "Demo Host Plugin"
version = "1.0.0"
api_version = 1

[capabilities]
host_blocks = true
command_lenses = true
"#,
    )
    .unwrap();
    fs::write(
        pdir.join("host.luau"),
        r#"--!strict
local M = {}

function M.init(): ()
    lyrel.emit_block({
        kind = "demo.summary",
        title = "Build Summary",
        payload = { status = "green", count = 42 },
    })

    lyrel.register_lens({
        id = "demo.echo_lens",
        match_prefix = "demo-check",
        render = function(ctx)
            return {
                title = "Demo Check: " .. ctx.cmdline,
                summary = "exit=" .. tostring(ctx.exit_code or 0) .. " out=" .. ctx.output,
                lines = { "parsed:" .. ctx.output },
            }
        end,
    })
end

return M
"#,
    )
    .unwrap();

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("demo-host"), Some(HostPluginStatus::Active));

    let blocks = pool.host_blocks();
    assert_eq!(blocks.len(), 1);
    assert_eq!(blocks[0].plugin_id, "demo-host");
    assert_eq!(blocks[0].kind, "demo.summary");
    assert_eq!(blocks[0].title, "Build Summary");
    assert_eq!(blocks[0].payload["status"], "green");
    assert_eq!(blocks[0].payload["count"], 42);

    // Cross-client reconstructible JSON roundtrip.
    let wire = serde_json::to_string(&blocks[0]).unwrap();
    let decoded: lyrel_luau::host::HostBlockRecord = serde_json::from_str(&wire).unwrap();
    assert_eq!(decoded, blocks[0]);

    // Custom Command Lens invocation.
    let rendered = pool
        .render_lens(&HostLensContext {
            cmdline: "demo-check --fast".to_owned(),
            output: "all ok".to_owned(),
            exit_code: Some(0),
        })
        .expect("custom lens should match and render");
    assert_eq!(rendered.plugin_id, "demo-host");
    assert_eq!(rendered.lens_id, "demo.echo_lens");
    assert_eq!(rendered.title, "Demo Check: demo-check --fast");
    assert!(rendered.summary.contains("all ok"));
    assert_eq!(rendered.lines, vec!["parsed:all ok"]);
}

#[test]
fn host_plugin_unauthorized_calls_are_denied_fail_closed() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let allowed_dir = tempfile::tempdir().unwrap();
    let secret_dir = tempfile::tempdir().unwrap();
    let allowed_file = allowed_dir.path().join("ok.txt");
    let secret_file = secret_dir.path().join("secret.txt");
    fs::write(&allowed_file, "hello-allowed").unwrap();
    fs::write(&secret_file, "top-secret").unwrap();

    let pdir = plugins_dir.path().join("restricted");
    fs::create_dir_all(&pdir).unwrap();
    let allowed_escaped = allowed_dir.path().to_string_lossy().replace('\\', "\\\\");
    fs::write(
        pdir.join("plugin.toml"),
        format!(
            r#"
id = "restricted"
name = "Restricted Plugin"
version = "1.0.0"
api_version = 1

[capabilities]
fs_read = ["{allowed_escaped}"]
"#
        ),
    )
    .unwrap();

    let allowed_file_lit = allowed_file.to_string_lossy().replace('\\', "\\\\");
    let secret_file_lit = secret_file.to_string_lossy().replace('\\', "\\\\");
    fs::write(
        pdir.join("host.luau"),
        format!(
            r#"--!strict
local M = {{}}

function M.test_allowed_read(): string
    return lyrel.fs.read("{allowed_file_lit}")
end

function M.test_denied_read(): string
    return lyrel.fs.read("{secret_file_lit}")
end

function M.test_denied_write(): ()
    lyrel.fs.write("{allowed_file_lit}", "mutated")
end

function M.test_denied_net(): string
    return lyrel.net.fetch("example.com", "/")
end

function M.test_denied_process(): string
    return lyrel.process.exec("whoami", {{}})
end

function M.test_denied_block(): ()
    lyrel.emit_block({{ kind = "x", title = "x", payload = {{}} }})
end

function M.test_denied_lens(): ()
    lyrel.register_lens({{ id = "x", match_prefix = "x", render = function(c) return nil end }})
end

return M
"#
        ),
    )
    .unwrap();

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("restricted"), Some(HostPluginStatus::Active));

    let ok = pool
        .call_sync_json("restricted", "test_allowed_read", serde_json::Value::Null)
        .expect("allowed fs_read path should succeed");
    assert_eq!(ok, serde_json::json!("hello-allowed"));

    for fn_name in [
        "test_denied_read",
        "test_denied_write",
        "test_denied_net",
        "test_denied_process",
        "test_denied_block",
        "test_denied_lens",
    ] {
        let err = pool
            .call_sync_json("restricted", fn_name, serde_json::Value::Null)
            .expect_err(&format!("{fn_name} must be denied fail-closed"));
        assert!(
            err.to_string().contains("denied"),
            "{fn_name} error should state denial, got: {err}"
        );
    }
    assert_eq!(
        fs::read_to_string(&allowed_file).unwrap(),
        "hello-allowed",
        "denied write must not mutate file"
    );
}

#[test]
fn host_plugin_sync_timeout_and_oom_quarantine_individually_and_reload_cancels_async() {
    let plugins_dir = tempfile::tempdir().unwrap();

    // Healthy sibling plugin
    let healthy = plugins_dir.path().join("healthy");
    fs::create_dir_all(&healthy).unwrap();
    fs::write(
        healthy.join("plugin.toml"),
        "id = \"healthy\"\nname = \"Healthy\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        healthy.join("host.luau"),
        "--!strict\nlocal M = {}\nfunction M.ping(): string return \"pong\" end\nreturn M\n",
    )
    .unwrap();

    // Infinite-loop plugin
    let spinner = plugins_dir.path().join("spinner");
    fs::create_dir_all(&spinner).unwrap();
    fs::write(
        spinner.join("plugin.toml"),
        "id = \"spinner\"\nname = \"Spinner\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        spinner.join("host.luau"),
        "--!strict\nlocal M = {}\nfunction M.hang(): () while true do end end\nreturn M\n",
    )
    .unwrap();

    // Memory bomb plugin (> 32 MiB)
    let oom = plugins_dir.path().join("oom");
    fs::create_dir_all(&oom).unwrap();
    fs::write(
        oom.join("plugin.toml"),
        "id = \"oom\"\nname = \"OOM\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        oom.join("host.luau"),
        "--!strict\nlocal M = {}\nfunction M.blowup(): ()\n  local t = {}\n  local chunk = string.rep(\"A\", 1024 * 1024)\n  for i = 1, 64 do t[i] = chunk .. tostring(i) end\nend\nreturn M\n",
    )
    .unwrap();

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("healthy"), Some(HostPluginStatus::Active));
    assert_eq!(pool.status("spinner"), Some(HostPluginStatus::Active));
    assert_eq!(pool.status("oom"), Some(HostPluginStatus::Active));

    // Sync call exceeding 50 ms is interrupted and quarantines only `spinner`.
    let start = Instant::now();
    let err = pool
        .call_sync_json("spinner", "hang", serde_json::Value::Null)
        .expect_err("infinite loop must be interrupted by 50 ms sync quota");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "sync timeout must abort promptly, took {:?}",
        start.elapsed()
    );
    assert!(
        err.to_string().contains("quota") || err.to_string().contains("timeout"),
        "unexpected error: {err}"
    );
    assert!(matches!(
        pool.status("spinner"),
        Some(HostPluginStatus::Quarantined { .. })
    ));

    // OOM exceeding 32 MiB quarantines only `oom`.
    let err = pool
        .call_sync_json("oom", "blowup", serde_json::Value::Null)
        .expect_err("memory bomb must hit 32 MiB cap");
    assert!(
        err.to_string().to_lowercase().contains("memory"),
        "expected memory error, got: {err}"
    );
    assert!(matches!(
        pool.status("oom"),
        Some(HostPluginStatus::Quarantined { .. })
    ));

    // Healthy sibling plugin continues working unaffected!
    let pong = pool
        .call_sync_json("healthy", "ping", serde_json::Value::Null)
        .expect("healthy sibling must remain unaffected");
    assert_eq!(pong, serde_json::json!("pong"));

    // Async task on a fresh spinner is auto-cancelled on unload!
    let async_dir = tempfile::tempdir().unwrap();
    let async_p = async_dir.path().join("async-spin");
    fs::create_dir_all(&async_p).unwrap();
    fs::write(
        async_p.join("plugin.toml"),
        "id = \"async-spin\"\nname = \"Async Spin\"\nversion = \"1.0.0\"\napi_version = 1\n",
    )
    .unwrap();
    fs::write(
        async_p.join("host.luau"),
        "--!strict\nlocal M = {}\nfunction M.long_task(): () while true do end end\nreturn M\n",
    )
    .unwrap();
    let async_pool = HostPluginPool::load_from_dir(async_dir.path());
    let handle = async_pool
        .spawn_async_json("async-spin", "long_task", serde_json::Value::Null)
        .expect("spawn async task");
    std::thread::sleep(Duration::from_millis(30));
    let cancel_start = Instant::now();
    async_pool.unload_all();
    let res = handle.join().expect("async task thread should finish");
    assert!(res.is_err(), "unloaded async task must be cancelled");
    assert!(
        cancel_start.elapsed() < Duration::from_secs(1),
        "async cancellation on unload must be immediate"
    );
}
