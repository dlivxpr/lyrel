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

// ---------------------------------------------------------------------------
// H1 (#650) host-half hardening: command path policy, cancellable bounded exec,
// regular-file/size-capped fs.read, resilient lens chains, bounded queues, and
// lock-free global memory accounting.
// ---------------------------------------------------------------------------

use std::path::Path;

use lyrel_luau::manifest::discover_plugins;

fn write_host_plugin(plugins_dir: &Path, id: &str, toml_caps: &str, host_src: &str) {
    let pdir = plugins_dir.join(id);
    fs::create_dir_all(&pdir).unwrap();
    fs::write(
        pdir.join("plugin.toml"),
        format!(
            "id = \"{id}\"\nname = \"{id}\"\nversion = \"1.0.0\"\napi_version = 1\n{toml_caps}"
        ),
    )
    .unwrap();
    fs::write(pdir.join("host.luau"), host_src).unwrap();
}

fn lua_str(s: &str) -> String {
    s.replace('\\', "\\\\")
}

#[test]
fn process_exec_rejects_path_qualified_bypass_and_accepts_canonical_absolute_paths() {
    let fixture = crate::host_exec_fixture_path();
    let fixture_lit = lua_str(&fixture.to_string_lossy());
    let plugins_dir = tempfile::tempdir().unwrap();

    // Plugin allowlisting the fixture by absolute path must run it, and must
    // not run a different binary living at a non-allowlisted path.
    let decoy_dir = tempfile::tempdir().unwrap();
    let decoy = decoy_dir
        .path()
        .join(format!("decoy{}", std::env::consts::EXE_SUFFIX));
    fs::copy(&fixture, &decoy).unwrap();
    let decoy_lit = lua_str(&decoy.to_string_lossy());

    let abs_pdir = plugins_dir.path().join("abs-exec");
    fs::create_dir_all(&abs_pdir).unwrap();
    fs::write(
        abs_pdir.join("plugin.toml"),
        format!(
            "id = \"abs-exec\"\nname = \"abs-exec\"\nversion = \"1.0.0\"\napi_version = 1\n\n[capabilities]\nprocess_exec = [\"{fixture_lit}\"]\n"
        ),
    )
    .unwrap();
    fs::write(
        abs_pdir.join("host.luau"),
        format!(
            r#"--!strict
local M = {{}}
function M.run_echo(): string
    return lyrel.process.exec("{fixture_lit}", {{"echo", "hello-lyrel"}})
end
function M.run_decoy(): string
    return lyrel.process.exec("{decoy_lit}", {{"echo", "nope"}})
end
return M
"#
        ),
    )
    .unwrap();

    // Plugin allowlisting only the bare name "whoami" must reject any
    // path-qualified invocation, even one whose file name is exactly "whoami"
    // (the basename-only bypass).
    let impostor_dir = tempfile::tempdir().unwrap();
    let impostor = impostor_dir.path().join("whoami");
    fs::copy(&fixture, &impostor).unwrap();
    let impostor_lit = lua_str(&impostor.to_string_lossy());
    write_host_plugin(
        plugins_dir.path(),
        "bare-exec",
        "[capabilities]\nprocess_exec = [\"whoami\"]\n",
        &format!(
            r#"--!strict
local M = {{}}
function M.bypass(): string
    return lyrel.process.exec("{impostor_lit}", {{}})
end
return M
"#
        ),
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("abs-exec"), Some(HostPluginStatus::Active));
    assert_eq!(pool.status("bare-exec"), Some(HostPluginStatus::Active));

    // A different binary at a non-allowlisted path is denied (before spawn, so
    // the assertion is insensitive to the 50 ms sync quota under CI load).
    let decoy_err = pool
        .call_sync_json("abs-exec", "run_decoy", serde_json::Value::Null)
        .expect_err("non-allowlisted binary must be denied");
    assert!(
        decoy_err.to_string().contains("denied"),
        "unexpected decoy error: {decoy_err}"
    );

    // Path-qualified command whose basename matches a bare allowlist entry is
    // rejected before spawn.
    let bypass_err = pool
        .call_sync_json("bare-exec", "bypass", serde_json::Value::Null)
        .expect_err("path-qualified bypass of a bare allowlist entry must be denied");
    assert!(
        bypass_err.to_string().contains("denied"),
        "unexpected bypass error: {bypass_err}"
    );

    // Absolute allowlist entry runs its exact canonical path. A real child
    // process can exceed the 50 ms sync quota under parallel CI load, so this
    // leg uses the 2 s async seam (the sync quota itself is pinned by the
    // dedicated hang/quota tests below).
    let echo = pool
        .spawn_async_json("abs-exec", "run_echo", serde_json::Value::Null)
        .expect("spawn allowlisted echo exec")
        .join()
        .expect("echo exec thread should finish")
        .expect("allowlisted absolute path must execute");
    assert!(
        echo.as_str().is_some_and(|s| s.contains("hello-lyrel")),
        "unexpected echo output: {echo}"
    );
}

#[test]
fn process_exec_kills_hanging_child_within_quota_and_unload_reaps_promptly() {
    let fixture = crate::host_exec_fixture_path();
    let fixture_lit = lua_str(&fixture.to_string_lossy());
    let plugins_dir = tempfile::tempdir().unwrap();
    write_host_plugin(
        plugins_dir.path(),
        "hang-plug",
        &format!("[capabilities]\nprocess_exec = [\"{fixture_lit}\"]\n"),
        &format!(
            r#"--!strict
local M = {{}}
function M.hang(): string
    return lyrel.process.exec("{fixture_lit}", {{"hang"}})
end
return M
"#
        ),
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("hang-plug"), Some(HostPluginStatus::Active));

    // Sync budget is 50 ms: the 60 s child must be killed and reaped instead
    // of blocking the worker (and the interrupt never fires while Rust-side
    // polling holds the worker, so the exec loop must watch the deadline).
    let start = Instant::now();
    let err = pool
        .call_sync_json("hang-plug", "hang", serde_json::Value::Null)
        .expect_err("hanging child must be killed by the sync quota");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "hanging exec must abort promptly, took {:?}",
        start.elapsed()
    );
    assert!(
        err.to_string().contains("cancelled"),
        "unexpected exec error: {err}"
    );
    assert!(
        matches!(
            pool.status("hang-plug"),
            Some(HostPluginStatus::Quarantined { .. })
        ),
        "quota-exceeding exec must quarantine the plugin"
    );

    // Unloading while an async exec runs must kill the child and return
    // promptly instead of hanging for the child's full lifetime.
    let pool2 = HostPluginPool::load_from_dir(plugins_dir.path());
    let handle = pool2
        .spawn_async_json("hang-plug", "hang", serde_json::Value::Null)
        .expect("spawn async hang exec");
    std::thread::sleep(Duration::from_millis(50));
    let unload_start = Instant::now();
    pool2.unload_all();
    assert!(
        unload_start.elapsed() < Duration::from_secs(1),
        "unload_all must reap the hanging child promptly, took {:?}",
        unload_start.elapsed()
    );
    let res = handle.join().expect("async exec thread should finish");
    assert!(res.is_err(), "killed async exec must report an error");
}

#[test]
fn process_exec_caps_combined_output_at_one_mib() {
    let fixture = crate::host_exec_fixture_path();
    let fixture_lit = lua_str(&fixture.to_string_lossy());
    let plugins_dir = tempfile::tempdir().unwrap();
    write_host_plugin(
        plugins_dir.path(),
        "spam-plug",
        &format!("[capabilities]\nprocess_exec = [\"{fixture_lit}\"]\n"),
        &format!(
            r#"--!strict
local M = {{}}
function M.spam(): string
    return lyrel.process.exec("{fixture_lit}", {{"spam"}})
end
return M
"#
        ),
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    let handle = pool
        .spawn_async_json("spam-plug", "spam", serde_json::Value::Null)
        .expect("spawn async spam exec");
    let out = handle
        .join()
        .expect("spam exec thread should finish")
        .expect("spam exec should complete within the async budget");
    let out = out.as_str().expect("exec returns a string").to_owned();
    assert!(
        out.len() <= lyrel_luau::HOST_PROCESS_EXEC_OUTPUT_BYTES,
        "combined stdout/stderr output must be capped at 1 MiB, got {} bytes",
        out.len()
    );
    assert!(
        out.len() > 512 * 1024,
        "substantial output should still flow up to the cap, got {} bytes",
        out.len()
    );
    assert!(out.starts_with("spam-line-"));
}

#[test]
fn fs_read_rejects_non_regular_files_and_enforces_four_mib_cap() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let data_dir = tempfile::tempdir().unwrap();
    let small = data_dir.path().join("ok.txt");
    fs::write(&small, "hello-fs").unwrap();
    let big = data_dir.path().join("big.bin");
    fs::write(&big, vec![b'x'; 5 * 1024 * 1024]).unwrap();
    let data_lit = lua_str(&data_dir.path().to_string_lossy());
    let small_lit = lua_str(&small.to_string_lossy());
    let big_lit = lua_str(&big.to_string_lossy());

    write_host_plugin(
        plugins_dir.path(),
        "reader",
        &format!("[capabilities]\nfs_read = [\"{data_lit}\"]\n"),
        &format!(
            r#"--!strict
local M = {{}}
function M.read_ok(): string
    return lyrel.fs.read("{small_lit}")
end
function M.read_dir(): string
    return lyrel.fs.read("{data_lit}")
end
function M.read_big(): string
    return lyrel.fs.read("{big_lit}")
end
return M
"#
        ),
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("reader"), Some(HostPluginStatus::Active));

    let ok = pool
        .call_sync_json("reader", "read_ok", serde_json::Value::Null)
        .expect("small regular file should read fine");
    assert_eq!(ok, serde_json::json!("hello-fs"));

    let dir_err = pool
        .call_sync_json("reader", "read_dir", serde_json::Value::Null)
        .expect_err("directories are not regular files");
    assert!(
        dir_err.to_string().contains("regular file"),
        "unexpected directory-read error: {dir_err}"
    );

    let big_err = pool
        .call_sync_json("reader", "read_big", serde_json::Value::Null)
        .expect_err("5 MiB file must exceed the 4 MiB read cap");
    assert!(
        big_err.to_string().contains("cap"),
        "unexpected big-file error: {big_err}"
    );
}

#[test]
fn quarantine_removes_zombie_lenses_and_downstream_lenses_keep_rendering() {
    let plugins_dir = tempfile::tempdir().unwrap();
    write_host_plugin(
        plugins_dir.path(),
        "first",
        "[capabilities]\ncommand_lenses = true\n",
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "first.lens",
        match_prefix = "zz-first",
        render = function(ctx)
            return { title = "first", summary = ctx.cmdline, lines = {} }
        end,
    })
end
function M.spin(): () while true do end end
return M
"#,
    );
    write_host_plugin(
        plugins_dir.path(),
        "second",
        "[capabilities]\ncommand_lenses = true\n",
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "second.lens",
        match_prefix = "zz-second",
        render = function(ctx)
            return { title = "second", summary = ctx.cmdline, lines = {} }
        end,
    })
end
return M
"#,
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("first"), Some(HostPluginStatus::Active));
    assert_eq!(pool.status("second"), Some(HostPluginStatus::Active));
    let ids = pool.registered_lens_ids();
    assert!(ids.contains(&"first.lens".to_owned()));
    assert!(ids.contains(&"second.lens".to_owned()));

    // Quarantine the first plugin; its lens registration must disappear.
    let err = pool
        .call_sync_json("first", "spin", serde_json::Value::Null)
        .expect_err("infinite loop must hit the sync quota");
    assert!(
        err.to_string().contains("quota") || err.to_string().contains("timeout"),
        "unexpected spin error: {err}"
    );
    assert!(matches!(
        pool.status("first"),
        Some(HostPluginStatus::Quarantined { .. })
    ));
    let ids = pool.registered_lens_ids();
    assert!(
        !ids.contains(&"first.lens".to_owned()),
        "quarantine must drop stale lens registrations, got {ids:?}"
    );
    assert!(ids.contains(&"second.lens".to_owned()));

    // The healthy downstream plugin still renders.
    let rendered = pool
        .render_lens(&HostLensContext {
            cmdline: "zz-second run".to_owned(),
            output: String::new(),
            exit_code: Some(0),
        })
        .expect("downstream healthy lens must keep rendering");
    assert_eq!(rendered.plugin_id, "second");
    assert_eq!(rendered.lens_id, "second.lens");

    // The quarantined prefix no longer renders anything.
    assert!(
        pool.render_lens(&HostLensContext {
            cmdline: "zz-first run".to_owned(),
            output: String::new(),
            exit_code: Some(0),
        })
        .is_none()
    );
}

#[test]
fn sync_calls_and_lens_rendering_degrade_while_async_task_runs() {
    let plugins_dir = tempfile::tempdir().unwrap();
    write_host_plugin(
        plugins_dir.path(),
        "busy",
        "[capabilities]\ncommand_lenses = true\n",
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "busy.lens",
        match_prefix = "qq",
        render = function(ctx)
            return { title = "busy", summary = ctx.cmdline, lines = {} }
        end,
    })
end
function M.long_task(): () while true do end end
function M.ping(): string return "pong" end
return M
"#,
    );

    let pool = HostPluginPool::load_from_dir(plugins_dir.path());
    assert_eq!(pool.status("busy"), Some(HostPluginStatus::Active));

    // Occupy the worker with a 2 s async task, then verify the sync seam
    // degrades quickly instead of head-of-line blocking.
    let _handle = pool
        .spawn_async_json("busy", "long_task", serde_json::Value::Null)
        .expect("spawn async long task");
    std::thread::sleep(Duration::from_millis(150));

    let start = Instant::now();
    let err = pool
        .call_sync_json("busy", "ping", serde_json::Value::Null)
        .expect_err("sync call must degrade while the worker is busy");
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "sync call must not block behind the async task, took {:?}",
        start.elapsed()
    );
    assert!(
        err.to_string().contains("busy"),
        "unexpected sync-call error: {err}"
    );

    let start = Instant::now();
    let lens = pool.render_lens(&HostLensContext {
        cmdline: "qq run".to_owned(),
        output: String::new(),
        exit_code: Some(0),
    });
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "lens rendering must not block behind the async task, took {:?}",
        start.elapsed()
    );
    assert!(lens.is_none(), "busy plugin lens must degrade to no lens");
}

#[test]
fn global_memory_cap_counts_busy_plugins_without_queue_probe() {
    let plugins_dir = tempfile::tempdir().unwrap();
    // Each plugin retains 8 MiB; 8 MiB alone is under the 12 MiB global cap,
    // but both together exceed it.
    let alloc_src = r#"--!strict
local M = {}
function M.alloc(): string
    M.t = string.rep("A", 8 * 1024 * 1024)
    return "ok"
end
function M.long_task(): () while true do end end
return M
"#;
    write_host_plugin(plugins_dir.path(), "heavy", "", alloc_src);
    write_host_plugin(plugins_dir.path(), "light", "", alloc_src);

    let pool = HostPluginPool::with_global_memory_cap(12 * 1024 * 1024);
    let (discovered, _errors) = discover_plugins(plugins_dir.path());
    for plugin in discovered {
        pool.load_plugin(plugin);
    }
    assert_eq!(pool.status("heavy"), Some(HostPluginStatus::Active));
    assert_eq!(pool.status("light"), Some(HostPluginStatus::Active));

    // Heavy retains 8 MiB: under the cap on its own, so it stays active.
    let ok = pool
        .call_sync_json("heavy", "alloc", serde_json::Value::Null)
        .expect("heavy alloc");
    assert_eq!(ok, serde_json::json!("ok"));
    assert_eq!(pool.status("heavy"), Some(HostPluginStatus::Active));

    // Occupy heavy's worker so a queue-based memory probe would time out and
    // undercount it as 0 bytes.
    let _task = pool
        .spawn_async_json("heavy", "long_task", serde_json::Value::Null)
        .expect("spawn heavy long task");
    std::thread::sleep(Duration::from_millis(100));

    // Light's alloc completes while heavy is busy; atomic accounting must
    // still see heavy's 8 MiB, putting the pool over the 12 MiB global cap.
    let ok = pool
        .call_sync_json("light", "alloc", serde_json::Value::Null)
        .expect("light alloc should still complete");
    assert_eq!(ok, serde_json::json!("ok"));
    match pool.status("light") {
        Some(HostPluginStatus::Quarantined { reason }) => assert!(
            reason.contains("global"),
            "light must be quarantined for the global cap: {reason}"
        ),
        other => panic!("light must be quarantined once busy heavy is counted: {other:?}"),
    }
    assert_eq!(
        pool.status("heavy"),
        Some(HostPluginStatus::Active),
        "the busy but innocent plugin must stay active"
    );
}

#[test]
fn reload_stops_previous_worker_and_replaces_stale_lens_registrations() {
    let plugins_dir = tempfile::tempdir().unwrap();
    let pdir = plugins_dir.path().join("reload-plug");
    fs::create_dir_all(&pdir).unwrap();
    fs::write(
        pdir.join("plugin.toml"),
        "id = \"reload-plug\"\nname = \"reload-plug\"\nversion = \"1.0.0\"\napi_version = 1\n\n[capabilities]\ncommand_lenses = true\n",
    )
    .unwrap();
    fs::write(
        pdir.join("host.luau"),
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "v1.lens",
        match_prefix = "rr",
        render = function(ctx) return { title = "v1", summary = ctx.cmdline, lines = {} } end,
    })
end
return M
"#,
    )
    .unwrap();

    let pool = HostPluginPool::new();
    let (discovered, _errors) = discover_plugins(plugins_dir.path());
    pool.load_plugin(discovered[0].clone());
    assert_eq!(pool.status("reload-plug"), Some(HostPluginStatus::Active));
    assert!(pool.registered_lens_ids().contains(&"v1.lens".to_owned()));

    // Rewrite the script as v2 and reload the same plugin id.
    fs::write(
        pdir.join("host.luau"),
        r#"--!strict
local M = {}
function M.init(): ()
    lyrel.register_lens({
        id = "v2.lens",
        match_prefix = "rr",
        render = function(ctx) return { title = "v2", summary = ctx.cmdline, lines = {} } end,
    })
end
return M
"#,
    )
    .unwrap();
    pool.load_plugin(discovered[0].clone());

    let ids = pool.registered_lens_ids();
    assert!(
        !ids.contains(&"v1.lens".to_owned()),
        "reloading must drop the previous worker's lens registrations, got {ids:?}"
    );
    assert_eq!(
        ids.iter().filter(|id| *id == "v2.lens").count(),
        1,
        "exactly one v2 lens registration expected: {ids:?}"
    );
    let rendered = pool
        .render_lens(&HostLensContext {
            cmdline: "rr run".to_owned(),
            output: String::new(),
            exit_code: Some(0),
        })
        .expect("reloaded lens renders");
    assert_eq!(rendered.lens_id, "v2.lens");
    assert_eq!(pool.status("reload-plug"), Some(HostPluginStatus::Active));
}
