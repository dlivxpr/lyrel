//! Isolated `host.luau` worker-pool runtime for `lyrel-runtime`.
//!
//! Enforces ADR-0011 quotas and fail-closed `plugin.toml` capability gating:
//! - 50 ms sync call quota / 2 s async call quota (auto-cancelled on reload/unload)
//! - 32 MiB per-plugin memory cap / 128 MiB global memory cap
//! - Fail-closed `host_blocks`, `command_lenses`, `fs_read`, `fs_write`,
//!   `network`, and `process_exec` policies
//! - Individual single-plugin quarantine on timeout or OOM without affecting
//!   healthy sibling plugins.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use mlua::{Error as LuaError, Function, Lua, LuaSerdeExt, RegistryKey, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::manifest::{DiscoveredPlugin, PluginCapabilities, PluginManifest, discover_plugins};
use crate::sandbox::{ExecutionGuard, create_sandboxed_vm};
use crate::{
    HOST_ASYNC_TIMEOUT, HOST_CALL_SLACK, HOST_FS_READ_MAX_BYTES, HOST_GLOBAL_MEMORY_BYTES,
    HOST_PLUGIN_MEMORY_BYTES, HOST_PROCESS_EXEC_OUTPUT_BYTES, HOST_SYNC_TIMEOUT,
    HOST_WORKER_QUEUE_DEPTH,
};

/// Cross-client reconstructible Host Block emitted by a `host.luau` plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostBlockRecord {
    pub plugin_id: String,
    pub kind: String,
    pub title: String,
    pub payload: JsonValue,
}

/// Input context passed to a `host.luau`-registered Command Lens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLensContext {
    pub cmdline: String,
    pub output: String,
    pub exit_code: Option<i32>,
}

/// Structured Command Lens card produced by a `host.luau` plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostLensOutput {
    pub plugin_id: String,
    pub lens_id: String,
    pub title: String,
    pub summary: String,
    pub lines: Vec<String>,
}

/// Runtime lifecycle status of a single host plugin.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HostPluginStatus {
    Active,
    Quarantined { reason: String },
    Unloaded,
}

struct RegisteredLensMeta {
    plugin_id: String,
    lens_id: String,
    match_prefix: String,
}

enum WorkerCommand {
    CallJson {
        fn_name: String,
        arg: JsonValue,
        timeout: Duration,
        reply: mpsc::Sender<Result<JsonValue>>,
    },
    RenderLens {
        lens_id: String,
        ctx: HostLensContext,
        reply: mpsc::Sender<Result<Option<HostLensOutput>>>,
    },
    Shutdown,
}

struct HostWorkerHandle {
    plugin_id: String,
    _manifest: PluginManifest,
    status: Mutex<HostPluginStatus>,
    guard: Arc<ExecutionGuard>,
    tx: Mutex<Option<mpsc::SyncSender<WorkerCommand>>>,
    join: Mutex<Option<JoinHandle<()>>>,
    shared: Arc<PoolShared>,
    /// Latest VM memory reading, stored by the worker after every call so the
    /// global memory-cap probe never has to queue behind busy workers.
    latest_memory: Arc<AtomicUsize>,
}

impl HostWorkerHandle {
    fn quarantine(&self, reason: String) {
        let mut status = self.status.lock().unwrap();
        *status = HostPluginStatus::Quarantined { reason };
        self.guard.cancel();
        if let Some(tx) = self.tx.lock().unwrap().take() {
            let _ = tx.try_send(WorkerCommand::Shutdown);
        }
        drop(status);
        self.remove_lens_registrations();
    }

    fn shutdown(&self) {
        self.guard.cancel();
        if let Some(tx) = self.tx.lock().unwrap().take() {
            let _ = tx.try_send(WorkerCommand::Shutdown);
        }
        if let Some(handle) = self.join.lock().unwrap().take() {
            let _ = handle.join();
        }
        let mut status = self.status.lock().unwrap();
        if matches!(*status, HostPluginStatus::Active) {
            *status = HostPluginStatus::Unloaded;
        }
        drop(status);
        self.remove_lens_registrations();
    }

    /// Drop this plugin's Command Lens registrations so quarantined, shut
    /// down, or replaced workers never leave zombie lenses behind.
    fn remove_lens_registrations(&self) {
        self.shared
            .lenses
            .lock()
            .unwrap()
            .retain(|lens| lens.plugin_id != self.plugin_id);
    }

    fn status(&self) -> HostPluginStatus {
        self.status.lock().unwrap().clone()
    }
}

/// Shared pool state collected across all loaded host plugins.
struct PoolShared {
    blocks: Mutex<Vec<HostBlockRecord>>,
    lenses: Mutex<Vec<RegisteredLensMeta>>,
}

/// Isolated worker-pool host for `host.luau` plugins inside `lyrel-runtime`.
pub struct HostPluginPool {
    workers: Mutex<HashMap<String, Arc<HostWorkerHandle>>>,
    shared: Arc<PoolShared>,
    global_cancel: Arc<AtomicBool>,
    global_memory_cap: usize,
}

impl Default for HostPluginPool {
    fn default() -> Self {
        Self::new()
    }
}

impl HostPluginPool {
    pub fn new() -> Self {
        Self::with_global_memory_cap(HOST_GLOBAL_MEMORY_BYTES)
    }

    pub fn with_global_memory_cap(global_memory_cap: usize) -> Self {
        Self {
            workers: Mutex::new(HashMap::new()),
            shared: Arc::new(PoolShared {
                blocks: Mutex::new(Vec::new()),
                lenses: Mutex::new(Vec::new()),
            }),
            global_cancel: Arc::new(AtomicBool::new(false)),
            global_memory_cap,
        }
    }

    /// Discover and load all `host.luau` plugins from `plugins_dir` (e.g.
    /// `~/.config/lyrel/plugins/`). Invalid or misbehaving plugins are
    /// quarantined individually without blocking healthy siblings.
    pub fn load_from_dir(plugins_dir: &Path) -> Self {
        let pool = Self::new();
        let (discovered, _errors) = discover_plugins(plugins_dir);
        for plugin in discovered {
            if plugin.host_script.is_some() {
                pool.load_plugin(plugin);
            }
        }
        pool
    }

    pub fn load_plugin(&self, plugin: DiscoveredPlugin) {
        let Some(script_path) = plugin.host_script.clone() else {
            return;
        };
        let plugin_id = plugin.manifest.id.clone();

        // Reloading a plugin id stops the previous worker thread and drops its
        // stale lens registrations before the new worker boots.
        let replaced: Option<Arc<HostWorkerHandle>> = {
            let mut workers = self.workers.lock().unwrap();
            workers.remove(&plugin_id)
        };
        if let Some(old) = replaced {
            old.shutdown();
        }

        let source = match std::fs::read_to_string(&script_path) {
            Ok(src) => src,
            Err(err) => {
                self.insert_quarantined(
                    plugin.manifest,
                    format!("failed to read host script: {err}"),
                );
                return;
            }
        };

        let cancelled = Arc::new(AtomicBool::new(false));
        let guard = ExecutionGuard::new(cancelled);
        let (tx, rx) = mpsc::sync_channel::<WorkerCommand>(HOST_WORKER_QUEUE_DEPTH);
        let (init_tx, init_rx) = mpsc::channel::<Result<()>>();
        let shared = Arc::clone(&self.shared);
        let manifest = plugin.manifest.clone();
        let worker_guard = Arc::clone(&guard);
        let global_cancel = Arc::clone(&self.global_cancel);
        let latest_memory = Arc::new(AtomicUsize::new(0));

        let join = thread::Builder::new()
            .name(format!("lyrel-host-luau-{plugin_id}"))
            .spawn({
                let latest_memory = Arc::clone(&latest_memory);
                move || {
                    run_host_worker(
                        manifest,
                        source,
                        worker_guard,
                        global_cancel,
                        shared,
                        rx,
                        init_tx,
                        latest_memory,
                    );
                }
            });

        match join {
            Ok(handle) => {
                let init_result = init_rx
                    .recv_timeout(Duration::from_secs(2))
                    .unwrap_or_else(|_| Err(anyhow!("host plugin init timed out")));
                let status = match init_result {
                    Ok(()) => HostPluginStatus::Active,
                    Err(err) => {
                        guard.cancel();
                        let _ = tx.try_send(WorkerCommand::Shutdown);
                        HostPluginStatus::Quarantined {
                            reason: err.to_string(),
                        }
                    }
                };
                let is_active = matches!(status, HostPluginStatus::Active);
                let worker = Arc::new(HostWorkerHandle {
                    plugin_id: plugin_id.clone(),
                    _manifest: plugin.manifest,
                    status: Mutex::new(status),
                    guard,
                    tx: Mutex::new(is_active.then_some(tx)),
                    join: Mutex::new(Some(handle)),
                    shared: Arc::clone(&self.shared),
                    latest_memory,
                });
                if !is_active {
                    // A failed init may already have registered lenses; drop them.
                    worker.remove_lens_registrations();
                }
                self.workers
                    .lock()
                    .unwrap()
                    .insert(plugin_id.clone(), worker);
                if is_active {
                    self.enforce_global_memory_cap(&plugin_id);
                }
            }
            Err(err) => {
                self.insert_quarantined(
                    plugin.manifest,
                    format!("failed to spawn host worker thread: {err}"),
                );
            }
        }
    }

    fn insert_quarantined(&self, manifest: PluginManifest, reason: String) {
        let id = manifest.id.clone();
        let worker = Arc::new(HostWorkerHandle {
            plugin_id: id.clone(),
            _manifest: manifest,
            status: Mutex::new(HostPluginStatus::Quarantined { reason }),
            guard: ExecutionGuard::new(Arc::new(AtomicBool::new(true))),
            tx: Mutex::new(None),
            join: Mutex::new(None),
            shared: Arc::clone(&self.shared),
            latest_memory: Arc::new(AtomicUsize::new(0)),
        });
        worker.remove_lens_registrations();
        self.workers.lock().unwrap().insert(id, worker);
    }

    pub fn status(&self, plugin_id: &str) -> Option<HostPluginStatus> {
        self.workers
            .lock()
            .unwrap()
            .get(plugin_id)
            .map(|w| w.status())
    }

    pub fn host_blocks(&self) -> Vec<HostBlockRecord> {
        self.shared.blocks.lock().unwrap().clone()
    }

    pub fn registered_lens_ids(&self) -> Vec<String> {
        self.shared
            .lenses
            .lock()
            .unwrap()
            .iter()
            .map(|l| l.lens_id.clone())
            .collect()
    }

    /// Invoke an exported synchronous function on `plugin_id` with the 50 ms
    /// sync quota. Timeout or OOM quarantines only `plugin_id`.
    pub fn call_sync_json(
        &self,
        plugin_id: &str,
        fn_name: &str,
        arg: JsonValue,
    ) -> Result<JsonValue> {
        self.call_with_timeout(plugin_id, fn_name, arg, HOST_SYNC_TIMEOUT)
    }

    /// Spawn an async host plugin task bounded by the 2 s async quota and
    /// automatically cancelled on `unload_all()` / reload.
    pub fn spawn_async_json(
        &self,
        plugin_id: &str,
        fn_name: &str,
        arg: JsonValue,
    ) -> Result<JoinHandle<Result<JsonValue>>> {
        let worker = self
            .workers
            .lock()
            .unwrap()
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown host plugin {plugin_id:?}"))?;
        let status = worker.status();
        if !matches!(status, HostPluginStatus::Active) {
            bail!("host plugin {plugin_id:?} is not active ({status:?})");
        }
        let tx = worker
            .tx
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("host plugin {plugin_id:?} worker is closed"))?;
        let fn_name = fn_name.to_owned();
        let pid = plugin_id.to_owned();
        let handle = thread::Builder::new()
            .name(format!("lyrel-host-async-{pid}"))
            .spawn(move || {
                let (reply_tx, reply_rx) = mpsc::channel();
                tx.try_send(WorkerCommand::CallJson {
                    fn_name,
                    arg,
                    timeout: HOST_ASYNC_TIMEOUT,
                    reply: reply_tx,
                })
                .map_err(|_| anyhow!("host plugin {pid:?} worker busy or terminated"))?;
                let res = reply_rx
                    .recv()
                    .map_err(|_| anyhow!("host plugin {pid:?} cancelled or terminated"))?;
                if let Err(ref err) = res
                    && is_quota_or_memory_error(err)
                {
                    worker.quarantine(err.to_string());
                }
                res
            })?;
        Ok(handle)
    }

    /// Render the first matching custom Command Lens registered by any active
    /// `host.luau` plugin.
    pub fn render_lens(&self, ctx: &HostLensContext) -> Option<HostLensOutput> {
        let trimmed = ctx.cmdline.trim();
        let candidates: Vec<(String, String)> = {
            let lenses = self.shared.lenses.lock().unwrap();
            lenses
                .iter()
                .filter(|meta| trimmed.starts_with(&meta.match_prefix))
                .map(|meta| (meta.plugin_id.clone(), meta.lens_id.clone()))
                .collect()
        };

        for (plugin_id, lens_id) in candidates {
            let Some(worker) = ({
                let workers = self.workers.lock().unwrap();
                workers.get(&plugin_id).cloned()
            }) else {
                // Missing worker (e.g. raced unload): skip this candidate and
                // keep trying healthy downstream lenses.
                continue;
            };
            if !matches!(worker.status(), HostPluginStatus::Active) {
                continue;
            }
            let Some(tx) = worker.tx.lock().unwrap().clone() else {
                continue;
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            if tx
                .try_send(WorkerCommand::RenderLens {
                    lens_id,
                    ctx: ctx.clone(),
                    reply: reply_tx,
                })
                .is_err()
            {
                continue;
            }
            // Terminal output processing is a hot path: never block behind a
            // stalled worker longer than the sync budget plus slack.
            match reply_rx.recv_timeout(HOST_SYNC_TIMEOUT + HOST_CALL_SLACK) {
                Ok(Ok(Some(output))) => return Some(output),
                Ok(Ok(None)) => continue,
                Ok(Err(err)) => {
                    if is_quota_or_memory_error(&err) {
                        worker.quarantine(err.to_string());
                    }
                }
                Err(_) => continue,
            }
        }
        None
    }

    /// Cancel all in-flight sync/async tasks and shut down all host plugin VMs.
    pub fn unload_all(&self) {
        self.global_cancel.store(true, Ordering::Release);
        let workers: Vec<Arc<HostWorkerHandle>> = {
            let guard = self.workers.lock().unwrap();
            guard.values().cloned().collect()
        };
        for worker in workers {
            worker.shutdown();
        }
        self.shared.lenses.lock().unwrap().clear();
    }

    fn call_with_timeout(
        &self,
        plugin_id: &str,
        fn_name: &str,
        arg: JsonValue,
        timeout: Duration,
    ) -> Result<JsonValue> {
        let worker = self
            .workers
            .lock()
            .unwrap()
            .get(plugin_id)
            .cloned()
            .ok_or_else(|| anyhow!("unknown host plugin {plugin_id:?}"))?;
        let status = worker.status();
        if !matches!(status, HostPluginStatus::Active) {
            bail!("host plugin {plugin_id:?} is not active ({status:?})");
        }
        let tx = worker
            .tx
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow!("host plugin {plugin_id:?} worker is closed"))?;

        let (reply_tx, reply_rx) = mpsc::channel();
        tx.try_send(WorkerCommand::CallJson {
            fn_name: fn_name.to_owned(),
            arg,
            timeout,
            reply: reply_tx,
        })
        .map_err(|_| anyhow!("host plugin {plugin_id:?} worker busy or terminated"))?;

        // The worker arms the same `timeout` budget once it dequeues the
        // command, so the reply lands within `timeout` plus queueing slack;
        // anything longer means the worker is stuck behind async work and the
        // caller must degrade instead of blocking its own hot path.
        let res = match reply_rx.recv_timeout(timeout + HOST_CALL_SLACK) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                bail!("host plugin {plugin_id:?} worker busy: call not answered within budget");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("host plugin {plugin_id:?} terminated");
            }
        };
        if let Err(ref err) = res {
            if is_quota_or_memory_error(err) {
                worker.quarantine(err.to_string());
            }
        } else {
            self.enforce_global_memory_cap(plugin_id);
        }
        res
    }

    fn enforce_global_memory_cap(&self, offender_id: &str) {
        let workers: Vec<(String, Arc<HostWorkerHandle>)> = {
            let map = self.workers.lock().unwrap();
            map.iter()
                .map(|(k, v)| (k.clone(), Arc::clone(v)))
                .collect()
        };
        let mut total = 0usize;
        for (_, worker) in &workers {
            if !matches!(worker.status(), HostPluginStatus::Active) {
                continue;
            }
            total = total.saturating_add(worker.latest_memory.load(Ordering::Acquire));
        }
        if total > self.global_memory_cap
            && let Some((_, offender)) = workers.iter().find(|(id, _)| id == offender_id)
        {
            offender.quarantine(format!(
                "global host plugin memory cap exceeded ({total} > {} bytes)",
                self.global_memory_cap
            ));
        }
    }
}

impl Drop for HostPluginPool {
    fn drop(&mut self) {
        self.unload_all();
    }
}

fn is_quota_or_memory_error(err: &anyhow::Error) -> bool {
    let msg = err.to_string().to_lowercase();
    msg.contains("quota")
        || msg.contains("timeout")
        || msg.contains("cancelled")
        || msg.contains("memory")
}

fn run_host_worker(
    manifest: PluginManifest,
    source: String,
    guard: Arc<ExecutionGuard>,
    global_cancel: Arc<AtomicBool>,
    shared: Arc<PoolShared>,
    rx: mpsc::Receiver<WorkerCommand>,
    init_tx: mpsc::Sender<Result<()>>,
    latest_memory: Arc<AtomicUsize>,
) {
    let lua = match create_sandboxed_vm(HOST_PLUGIN_MEMORY_BYTES, Arc::clone(&guard), false) {
        Ok(lua) => lua,
        Err(err) => {
            let _ = init_tx.send(Err(anyhow!("failed to create Luau VM: {err}")));
            return;
        }
    };

    let lens_callbacks: Arc<Mutex<HashMap<String, RegistryKey>>> =
        Arc::new(Mutex::new(HashMap::new()));

    if let Err(err) = install_host_api(
        &lua,
        &manifest,
        Arc::clone(&shared),
        Arc::clone(&lens_callbacks),
        Arc::clone(&guard),
        Arc::clone(&global_cancel),
    ) {
        let _ = init_tx.send(Err(anyhow!("failed to install host API: {err}")));
        return;
    }

    // Load module and call optional M.init() under the 50 ms sync quota.
    guard.arm(HOST_SYNC_TIMEOUT);
    let module_res: Result<Table> = (|| {
        let val: Value = lua
            .load(&source)
            .set_name(manifest.host_script_name())
            .eval()
            .map_err(|e| anyhow!("{e}"))?;
        let tbl = match val {
            Value::Table(t) => t,
            _ => bail!("host.luau must return a module table"),
        };
        if let Ok(init_fn) = tbl.get::<Function>("init") {
            init_fn.call::<()>(()).map_err(|e| anyhow!("{e}"))?;
        }
        Ok(tbl)
    })();
    guard.disarm();

    let module_table = match module_res {
        Ok(tbl) => {
            let _ = init_tx.send(Ok(()));
            tbl
        }
        Err(err) => {
            let _ = init_tx.send(Err(err));
            return;
        }
    };
    latest_memory.store(lua.used_memory(), Ordering::Release);

    for cmd in rx {
        if global_cancel.load(Ordering::Acquire) || guard.is_cancelled() {
            break;
        }
        match cmd {
            WorkerCommand::CallJson {
                fn_name,
                arg,
                timeout,
                reply,
            } => {
                guard.arm(timeout);
                let result = (|| -> Result<JsonValue> {
                    let func: Function = module_table
                        .get(fn_name.as_str())
                        .map_err(|e| anyhow!("missing function {fn_name:?}: {e}"))?;
                    let lua_arg = lua.to_value(&arg).map_err(|e| anyhow!("{e}"))?;
                    let ret: Value = func.call(lua_arg).map_err(|e| anyhow!("{e}"))?;
                    let json = serde_json::to_value(&ret).map_err(|e| anyhow!("{e}"))?;
                    Ok(json)
                })();
                guard.disarm();
                let _ = reply.send(result);
            }
            WorkerCommand::RenderLens {
                lens_id,
                ctx,
                reply,
            } => {
                guard.arm(HOST_SYNC_TIMEOUT);
                let result = (|| -> Result<Option<HostLensOutput>> {
                    let guard_map = lens_callbacks.lock().unwrap();
                    let Some(key) = guard_map.get(&lens_id) else {
                        return Ok(None);
                    };
                    let func: Function = lua.registry_value(key).map_err(|e| anyhow!("{e}"))?;
                    let ctx_tbl = lua.create_table().map_err(|e| anyhow!("{e}"))?;
                    ctx_tbl
                        .set("cmdline", ctx.cmdline.as_str())
                        .map_err(|e| anyhow!("{e}"))?;
                    ctx_tbl
                        .set("output", ctx.output.as_str())
                        .map_err(|e| anyhow!("{e}"))?;
                    if let Some(code) = ctx.exit_code {
                        ctx_tbl.set("exit_code", code).map_err(|e| anyhow!("{e}"))?;
                    }
                    let val: Value = func.call(ctx_tbl).map_err(|e| anyhow!("{e}"))?;
                    match val {
                        Value::Nil => Ok(None),
                        Value::Table(tbl) => {
                            let title: String =
                                tbl.get("title").unwrap_or_else(|_| lens_id.clone());
                            let summary: String = tbl.get("summary").unwrap_or_default();
                            let mut lines = Vec::new();
                            if let Ok(lines_tbl) = tbl.get::<Table>("lines") {
                                for line in lines_tbl.sequence_values::<String>().flatten() {
                                    lines.push(line);
                                }
                            }
                            Ok(Some(HostLensOutput {
                                plugin_id: manifest.id.clone(),
                                lens_id: lens_id.clone(),
                                title,
                                summary,
                                lines,
                            }))
                        }
                        _ => bail!("lens render callback must return a table or nil"),
                    }
                })();
                guard.disarm();
                let _ = reply.send(result);
            }
            WorkerCommand::Shutdown => break,
        }
        latest_memory.store(lua.used_memory(), Ordering::Release);
    }
}

fn install_host_api(
    lua: &Lua,
    manifest: &PluginManifest,
    shared: Arc<PoolShared>,
    lens_callbacks: Arc<Mutex<HashMap<String, RegistryKey>>>,
    guard: Arc<ExecutionGuard>,
    global_cancel: Arc<AtomicBool>,
) -> mlua::Result<()> {
    let lyrel_tbl = lua.create_table()?;
    let plugin_id = manifest.id.clone();
    let caps = manifest.capabilities.clone();

    // lyrel.emit_block({ kind, title, payload })
    {
        let allowed = caps.host_blocks;
        let pid = plugin_id.clone();
        let shared = Arc::clone(&shared);
        let emit_block = lua.create_function(move |_, spec: Table| {
            if !allowed {
                return Err(LuaError::RuntimeError(
                    "capability denied: capabilities.host_blocks is false in plugin.toml"
                        .to_owned(),
                ));
            }
            let kind: String = spec.get("kind")?;
            let title: String = spec.get("title")?;
            let payload_val: Value = spec.get("payload").unwrap_or(Value::Nil);
            let payload = serde_json::to_value(&payload_val).unwrap_or(JsonValue::Null);
            shared.blocks.lock().unwrap().push(HostBlockRecord {
                plugin_id: pid.clone(),
                kind,
                title,
                payload,
            });
            Ok(())
        })?;
        lyrel_tbl.set("emit_block", emit_block)?;
    }

    // lyrel.register_lens({ id, match_prefix, render })
    {
        let allowed = caps.command_lenses;
        let pid = plugin_id.clone();
        let shared = Arc::clone(&shared);
        let callbacks = Arc::clone(&lens_callbacks);
        let register_lens = lua.create_function(move |lua, spec: Table| {
            if !allowed {
                return Err(LuaError::RuntimeError(
                    "capability denied: capabilities.command_lenses is false in plugin.toml"
                        .to_owned(),
                ));
            }
            let lens_id: String = spec.get("id")?;
            let match_prefix: String = spec.get("match_prefix")?;
            let render_fn: Function = spec.get("render")?;
            let key = lua.create_registry_value(render_fn)?;
            callbacks.lock().unwrap().insert(lens_id.clone(), key);
            shared.lenses.lock().unwrap().push(RegisteredLensMeta {
                plugin_id: pid.clone(),
                lens_id,
                match_prefix,
            });
            Ok(())
        })?;
        lyrel_tbl.set("register_lens", register_lens)?;
    }

    // lyrel.fs.read / lyrel.fs.write (fail-closed by capabilities.fs_read / fs_write)
    {
        let fs_tbl = lua.create_table()?;
        let read_prefixes = caps.fs_read.clone();
        let fs_read = lua.create_function(move |_, path_str: String| {
            let target = PathBuf::from(&path_str);
            if !is_path_allowed(&target, &read_prefixes) {
                return Err(LuaError::RuntimeError(format!(
                    "capability denied: fs_read for {path_str:?} not permitted by plugin.toml"
                )));
            }
            // Reject non-regular files (FIFOs, device nodes, sockets, symlinks)
            // and oversize files before allocating inside the VM.
            let meta = std::fs::symlink_metadata(&target).map_err(|err| {
                LuaError::RuntimeError(format!("fs.read failed: {err}"))
            })?;
            if !meta.file_type().is_file() {
                return Err(LuaError::RuntimeError(format!(
                    "fs.read failed: {path_str:?} is not a regular file"
                )));
            }
            if meta.len() > HOST_FS_READ_MAX_BYTES as u64 {
                return Err(LuaError::RuntimeError(format!(
                    "fs.read failed: {path_str:?} is {} bytes, exceeding the {HOST_FS_READ_MAX_BYTES}-byte cap",
                    meta.len()
                )));
            }
            let file = std::fs::File::open(&target)
                .map_err(|err| LuaError::RuntimeError(format!("fs.read failed: {err}")))?;
            let mut buf = Vec::with_capacity(meta.len() as usize);
            file.take(HOST_FS_READ_MAX_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .map_err(|err| LuaError::RuntimeError(format!("fs.read failed: {err}")))?;
            if buf.len() > HOST_FS_READ_MAX_BYTES {
                return Err(LuaError::RuntimeError(format!(
                    "fs.read failed: {path_str:?} exceeds the {HOST_FS_READ_MAX_BYTES}-byte cap"
                )));
            }
            String::from_utf8(buf)
                .map_err(|_| LuaError::RuntimeError("fs.read failed: file is not valid UTF-8".to_owned()))
        })?;
        fs_tbl.set("read", fs_read)?;

        let write_prefixes = caps.fs_write.clone();
        let fs_write = lua.create_function(move |_, (path_str, content): (String, String)| {
            let target = PathBuf::from(&path_str);
            if !is_path_allowed(&target, &write_prefixes) {
                return Err(LuaError::RuntimeError(format!(
                    "capability denied: fs_write for {path_str:?} not permitted by plugin.toml"
                )));
            }
            std::fs::write(&target, content)
                .map_err(|err| LuaError::RuntimeError(format!("fs.write failed: {err}")))
        })?;
        fs_tbl.set("write", fs_write)?;
        lyrel_tbl.set("fs", fs_tbl)?;
    }

    // lyrel.net.fetch (fail-closed by capabilities.network)
    {
        let net_tbl = lua.create_table()?;
        let allowed_hosts = caps.network.clone();
        let net_fetch = lua.create_function(move |_, (host, _path): (String, String)| {
            if !is_host_allowed(&host, &allowed_hosts) {
                return Err(LuaError::RuntimeError(format!(
                    "capability denied: network access to host {host:?} not permitted by plugin.toml"
                )));
            }
            Err::<String, _>(LuaError::RuntimeError(
                "network transport disabled in offline sandbox".to_owned(),
            ))
        })?;
        net_tbl.set("fetch", net_fetch)?;
        lyrel_tbl.set("net", net_tbl)?;
    }

    // lyrel.process.exec (fail-closed by capabilities.process_exec)
    {
        let proc_tbl = lua.create_table()?;
        let allowed_cmds = caps.process_exec.clone();
        let exec_guard = Arc::clone(&guard);
        let exec_cancel = Arc::clone(&global_cancel);
        let proc_exec = lua.create_function(move |_, (cmd, args): (String, Vec<String>)| {
            if !is_command_allowed(&cmd, &allowed_cmds) {
                return Err(LuaError::RuntimeError(format!(
                    "capability denied: process_exec for {cmd:?} not permitted by plugin.toml"
                )));
            }
            run_process_exec(&cmd, &args, &exec_guard, &exec_cancel)
        })?;
        proc_tbl.set("exec", proc_exec)?;
        lyrel_tbl.set("process", proc_tbl)?;
    }

    // Install into globals before sandbox freezes them (wait: sandbox(true) is already set,
    // so globals table in Luau sandbox mode is writable for the chunk's own env).
    lua.globals().set("lyrel", lyrel_tbl)?;
    Ok(())
}

fn is_path_allowed(target: &Path, allowed_prefixes: &[String]) -> bool {
    if allowed_prefixes.is_empty() {
        return false;
    }
    let resolved_target = canonicalize_best_effort(target);
    allowed_prefixes.iter().any(|prefix| {
        let resolved_prefix = canonicalize_best_effort(Path::new(prefix));
        resolved_target.starts_with(&resolved_prefix)
    })
}

fn canonicalize_best_effort(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| {
        if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
        {
            return canon_parent.join(name);
        }
        path.to_path_buf()
    })
}

fn is_host_allowed(host: &str, allowed_hosts: &[String]) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    allowed_hosts
        .iter()
        .any(|allowed| allowed.trim().to_ascii_lowercase() == lower)
}

/// A command counts as a bare name only when it carries no path separator, so
/// an allowlisted bare name can never be used to smuggle in a caller-supplied
/// path.
fn is_bare_command_name(cmd: &str) -> bool {
    !cmd.contains(['/', '\\'])
}

fn is_command_allowed(cmd: &str, allowed_cmds: &[String]) -> bool {
    let cmd_bare = is_bare_command_name(cmd);
    allowed_cmds.iter().any(|allowed| {
        if is_bare_command_name(allowed) {
            // Bare allowlist entries match only bare commands, resolved
            // exclusively via the trusted system PATH at spawn time.
            cmd_bare && allowed == cmd
        } else {
            // Path-qualified allowlist entries must equal the command's exact
            // canonical path.
            !cmd_bare
                && canonicalize_best_effort(Path::new(cmd))
                    == canonicalize_best_effort(Path::new(allowed))
        }
    })
}

/// Spawn `cmd` without blocking the worker thread, enforcing the armed
/// time budget (sync/async quota), global cancellation, and a combined
/// 1 MiB stdout/stderr cap. The child is killed and reaped on budget
/// exhaustion or unload so runtime shutdown never hangs on a stalled
/// subprocess.
fn run_process_exec(
    cmd: &str,
    args: &[String],
    guard: &ExecutionGuard,
    global_cancel: &AtomicBool,
) -> mlua::Result<String> {
    let mut child = std::process::Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| LuaError::RuntimeError(format!("process.exec failed to spawn: {err}")))?;

    let stdout = child
        .stdout
        .take()
        .expect("piped stdout");
    let stderr = child
        .stderr
        .take()
        .expect("piped stderr");

    // Reader threads drain both pipes concurrently so the child never stalls
    // on a full pipe; together they keep at most HOST_PROCESS_EXEC_OUTPUT_BYTES.
    let stdout_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
    let shared_total = Arc::new(AtomicUsize::new(0));
    let stdout_reader = spawn_pipe_limited_reader(
        stdout,
        Arc::clone(&stdout_buf),
        Arc::clone(&shared_total),
    );
    let stderr_reader = spawn_pipe_limited_reader(
        stderr,
        Arc::new(Mutex::new(Vec::<u8>::new())),
        Arc::clone(&shared_total),
    );

    enum Outcome {
        Exited,
        Cancelled(&'static str),
    }
    let outcome = loop {
        match child.try_wait() {
            Ok(Some(_status)) => break Outcome::Exited,
            Ok(None) => {}
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_reader.join();
                let _ = stderr_reader.join();
                return Err(LuaError::RuntimeError(format!(
                    "process.exec failed to poll child: {err}"
                )));
            }
        }
        if global_cancel.load(Ordering::Acquire) || guard.is_cancelled() {
            break Outcome::Cancelled("plugin unloading");
        }
        if let Some(remaining) = guard.remaining()
            && remaining.is_zero()
        {
            break Outcome::Cancelled("time budget exceeded");
        }
        thread::sleep(Duration::from_millis(2));
    };

    let _ = child.kill();
    let _ = child.wait();
    let _ = stdout_reader.join();
    let _ = stderr_reader.join();

    match outcome {
        Outcome::Exited => {
            let out = std::mem::take(&mut *stdout_buf.lock().unwrap());
            Ok(String::from_utf8_lossy(&out).into_owned())
        }
        Outcome::Cancelled(reason) => Err(LuaError::RuntimeError(format!(
            "process.exec cancelled: {reason}"
        ))),
    }
}

/// Copies `reader` into `sink`, capped across all readers by `shared_total`;
/// bytes past the cap are drained and discarded so the child never blocks.
fn spawn_pipe_limited_reader<R: Read + Send + 'static>(
    mut reader: R,
    sink: Arc<Mutex<Vec<u8>>>,
    shared_total: Arc<AtomicUsize>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("lyrel-host-exec-reader".to_owned())
        .spawn(move || {
            let mut chunk = [0u8; 8192];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let total = shared_total.load(Ordering::Acquire);
                        let keep = n.min(HOST_PROCESS_EXEC_OUTPUT_BYTES.saturating_sub(total));
                        if keep > 0 {
                            sink.lock().unwrap().extend_from_slice(&chunk[..keep]);
                            shared_total.store(total + keep, Ordering::Release);
                        }
                    }
                    Err(_) => break,
                }
            }
        })
        .expect("spawn exec pipe reader")
}

/// Helper for tests / diagnostics to inspect capability policy directly.
pub fn capabilities_allow_path_read(caps: &PluginCapabilities, path: &Path) -> bool {
    is_path_allowed(path, &caps.fs_read)
}
