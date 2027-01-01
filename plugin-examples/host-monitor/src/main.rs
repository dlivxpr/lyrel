use std::collections::BTreeMap;
use std::io::Write;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use lyrel_plugin_sdk::{
    HookDecision, IpcFrameError, PluginContext, PluginHandler, PluginHookName, PluginLogLevel,
    PluginRegistration, PluginSdkError, PluginServer, RpcCaller,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProcessMetric {
    name: String,
    pid: u32,
    memory_mb: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HostMetricsSnapshot {
    hostname: String,
    os: &'static str,
    arch: &'static str,
    cpu_cores: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu_percent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_used_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory_total_mb: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_free_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    disk_total_gb: Option<f64>,
    pid: u32,
    uptime_secs: u64,
    timestamp_ms: u64,
    top_processes: Vec<ProcessMetric>,
    summary: String,
}

#[derive(Debug, Clone)]
struct MonitorConfig {
    refresh_interval_ms: u64,
    show_cpu: bool,
    show_memory: bool,
    show_disk: bool,
    top_processes: usize,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            refresh_interval_ms: 3000,
            show_cpu: true,
            show_memory: true,
            show_disk: true,
            top_processes: 5,
        }
    }
}

impl MonitorConfig {
    fn merge_json(&mut self, value: Option<&Value>) {
        let Some(obj) = value.and_then(Value::as_object) else {
            return;
        };
        if let Some(v) = obj.get("refreshIntervalMs").and_then(Value::as_u64) {
            self.refresh_interval_ms = v.clamp(500, 60_000);
        }
        if let Some(v) = obj.get("showCpu").and_then(Value::as_bool) {
            self.show_cpu = v;
        }
        if let Some(v) = obj.get("showMemory").and_then(Value::as_bool) {
            self.show_memory = v;
        }
        if let Some(v) = obj.get("showDisk").and_then(Value::as_bool) {
            self.show_disk = v;
        }
        if let Some(v) = obj.get("topProcesses").and_then(Value::as_u64) {
            self.top_processes = (v as usize).clamp(1, 20);
        }
    }
}

struct SubscriberState {
    seq: u64,
}

struct HostMonitorPlugin {
    started_at: Instant,
    subscribers: BTreeMap<String, SubscriberState>,
    config_overrides: MonitorConfig,
}

impl HostMonitorPlugin {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            subscribers: BTreeMap::new(),
            config_overrides: MonitorConfig::default(),
        }
    }

    fn effective_config(&self, settings: &lyrel_plugin_sdk::PluginSettingsState) -> MonitorConfig {
        let mut cfg = self.config_overrides.clone();
        if let lyrel_plugin_sdk::PluginSettingsState::Ready { values, .. } = settings {
            cfg.merge_json(Some(values));
        }
        cfg
    }

    fn collect_snapshot(&self, cfg: &MonitorConfig) -> HostMetricsSnapshot {
        let hostname = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "localhost".to_owned());
        let cpu_cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let pid = std::process::id();
        let uptime_secs = self.started_at.elapsed().as_secs();
        let timestamp_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);

        let probed = probe_os_metrics(cfg.top_processes);

        let cpu_percent = if cfg.show_cpu {
            Some(probed.cpu_percent.unwrap_or(0.0))
        } else {
            None
        };
        let (memory_used_mb, memory_total_mb) = if cfg.show_memory {
            (
                Some(probed.memory_used_mb.unwrap_or(0)),
                Some(probed.memory_total_mb.unwrap_or(0)),
            )
        } else {
            (None, None)
        };
        let (disk_free_gb, disk_total_gb) = if cfg.show_disk {
            (
                Some(probed.disk_free_gb.unwrap_or(0.0)),
                Some(probed.disk_total_gb.unwrap_or(0.0)),
            )
        } else {
            (None, None)
        };

        let mut parts = vec![format!("{hostname} ({}/{}, {cpu_cores} cores)", std::env::consts::OS, std::env::consts::ARCH)];
        if let Some(cpu) = cpu_percent {
            parts.push(format!("CPU {cpu:.1}%"));
        }
        if let (Some(used), Some(total)) = (memory_used_mb, memory_total_mb) {
            parts.push(format!("Mem {used}/{total} MB"));
        }
        if let (Some(free), Some(total)) = (disk_free_gb, disk_total_gb) {
            parts.push(format!("Disk {free:.1}/{total:.1} GB free"));
        }

        HostMetricsSnapshot {
            hostname,
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
            cpu_cores,
            cpu_percent,
            memory_used_mb,
            memory_total_mb,
            disk_free_gb,
            disk_total_gb,
            pid,
            uptime_secs,
            timestamp_ms,
            top_processes: probed.processes,
            summary: parts.join(" · "),
        }
    }
}

#[derive(Default)]
struct OsProbeResult {
    cpu_percent: Option<f64>,
    memory_used_mb: Option<u64>,
    memory_total_mb: Option<u64>,
    disk_free_gb: Option<f64>,
    disk_total_gb: Option<f64>,
    processes: Vec<ProcessMetric>,
}

#[cfg(target_os = "windows")]
fn probe_os_metrics(top_n: usize) -> OsProbeResult {
    if std::env::var_os("LYREL_HOST_MONITOR_SKIP_OS_PROBE").is_some() {
        return OsProbeResult {
            processes: vec![ProcessMetric {
                name: "host-monitor".to_owned(),
                pid: std::process::id(),
                memory_mb: 8.0,
            }],
            ..Default::default()
        };
    }
    let script = format!(
        "$os=Get-CimInstance Win32_OperatingSystem; \
         $cpu=(Get-CimInstance Win32_Processor | Measure-Object LoadPercentage -Average).Average; \
         $disk=Get-CimInstance Win32_LogicalDisk -Filter 'DriveType=3' | Select-Object -First 1; \
         $procs=@(Get-Process | Sort-Object WorkingSet64 -Descending | Select-Object -First {top_n} | ForEach-Object {{ @{{name=$_.ProcessName;pid=$_.Id;memoryMb=[math]::Round($_.WorkingSet64/1MB,1)}} }}); \
         $tot=[math]::Round($os.TotalVisibleMemorySize/1024); \
         $free=[math]::Round($os.FreePhysicalMemory/1024); \
         @{{cpuPercent=[double]$cpu;memoryTotalMb=$tot;memoryUsedMb=($tot-$free);diskFreeGb=[math]::Round($disk.FreeSpace/1GB,1);diskTotalGb=[math]::Round($disk.Size/1GB,1);processes=$procs}} | ConvertTo-Json -Compress"
    );
    let Ok(output) = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .output()
    else {
        return OsProbeResult::default();
    };
    if !output.status.success() {
        return OsProbeResult::default();
    }
    let Ok(val) = serde_json::from_slice::<Value>(&output.stdout) else {
        return OsProbeResult::default();
    };
    let processes = val
        .get("processes")
        .and_then(|v| serde_json::from_value::<Vec<ProcessMetric>>(v.clone()).ok())
        .unwrap_or_default();
    OsProbeResult {
        cpu_percent: val.get("cpuPercent").and_then(Value::as_f64),
        memory_used_mb: val.get("memoryUsedMb").and_then(Value::as_u64),
        memory_total_mb: val.get("memoryTotalMb").and_then(Value::as_u64),
        disk_free_gb: val.get("diskFreeGb").and_then(Value::as_f64),
        disk_total_gb: val.get("diskTotalGb").and_then(Value::as_f64),
        processes,
    }
}

#[cfg(target_os = "linux")]
fn probe_os_metrics(top_n: usize) -> OsProbeResult {
    let mut out = OsProbeResult::default();
    if let Ok(meminfo) = std::fs::read_to_string("/proc/meminfo") {
        let mut total_kb = 0_u64;
        let mut avail_kb = 0_u64;
        for line in meminfo.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                avail_kb = rest.split_whitespace().next().and_then(|s| s.parse().ok()).unwrap_or(0);
            }
        }
        if total_kb > 0 {
            out.memory_total_mb = Some(total_kb / 1024);
            out.memory_used_mb = Some(total_kb.saturating_sub(avail_kb) / 1024);
        }
    }
    if let Ok(loadavg) = std::fs::read_to_string("/proc/loadavg")
        && let Some(first) = loadavg.split_whitespace().next()
        && let Ok(load1) = first.parse::<f64>()
    {
        let cores = std::thread::available_parallelism().map(|n| n.get() as f64).unwrap_or(1.0);
        out.cpu_percent = Some(((load1 / cores) * 100.0).min(100.0));
    }
    if let Ok(df) = Command::new("df").args(["-k", "."]).output()
        && df.status.success()
        && let Some(line) = String::from_utf8_lossy(&df.stdout).lines().nth(1)
    {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 {
            if let Ok(total_kb) = cols[1].parse::<f64>() {
                out.disk_total_gb = Some((total_kb / (1024.0 * 1024.0) * 10.0).round() / 10.0);
            }
            if let Ok(avail_kb) = cols[3].parse::<f64>() {
                out.disk_free_gb = Some((avail_kb / (1024.0 * 1024.0) * 10.0).round() / 10.0);
            }
        }
    }
    let _ = top_n;
    out
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
fn probe_os_metrics(top_n: usize) -> OsProbeResult {
    let _ = top_n;
    let mut out = OsProbeResult::default();
    if let Ok(df) = Command::new("df").args(["-k", "."]).output()
        && df.status.success()
        && let Some(line) = String::from_utf8_lossy(&df.stdout).lines().nth(1)
    {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 4 {
            if let Ok(total_kb) = cols[1].parse::<f64>() {
                out.disk_total_gb = Some((total_kb / (1024.0 * 1024.0) * 10.0).round() / 10.0);
            }
            if let Ok(avail_kb) = cols[3].parse::<f64>() {
                out.disk_free_gb = Some((avail_kb / (1024.0 * 1024.0) * 10.0).round() / 10.0);
            }
        }
    }
    out
}

impl PluginHandler for HostMonitorPlugin {
    fn version(&self) -> &str {
        "0.1.0"
    }

    fn registration(&self) -> PluginRegistration {
        PluginRegistration {
            rpc_methods: vec![
                "host_monitor.snapshot".to_owned(),
                "host_monitor.settings_info".to_owned(),
                "host_monitor.push_sample".to_owned(),
            ],
            subscription_methods: vec!["host_monitor.stream".to_owned()],
            ..Default::default()
        }
    }

    fn on_ready<W: Write>(&mut self, ctx: &mut PluginContext<'_, W>) -> Result<(), IpcFrameError> {
        ctx.lyrel.log(
            PluginLogLevel::Info,
            "host-monitor ready",
            Some(json!({ "pid": std::process::id() })),
        )
    }

    fn invoke<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        method: &str,
        input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<Value, PluginSdkError> {
        match method {
            "host_monitor.snapshot" => {
                let mut cfg = self.effective_config(ctx.lyrel.settings());
                cfg.merge_json(input.as_ref());
                let snap = self.collect_snapshot(&cfg);
                serde_json::to_value(&snap)
                    .map_err(|err| PluginSdkError::new("encode_error", err.to_string()))
            }
            "host_monitor.settings_info" => {
                if let Some(values) = input.as_ref().and_then(|v| v.get("values")) {
                    self.config_overrides.merge_json(Some(values));
                } else {
                    self.config_overrides.merge_json(input.as_ref());
                }
                let cfg = self.effective_config(ctx.lyrel.settings());
                Ok(json!({
                    "refreshIntervalMs": cfg.refresh_interval_ms,
                    "showCpu": cfg.show_cpu,
                    "showMemory": cfg.show_memory,
                    "showDisk": cfg.show_disk,
                    "topProcesses": cfg.top_processes,
                    "activeSubscribers": self.subscribers.len(),
                }))
            }
            "host_monitor.push_sample" => {
                let cfg = self.effective_config(ctx.lyrel.settings());
                let snap = self.collect_snapshot(&cfg);
                let payload = serde_json::to_value(&snap)
                    .map_err(|err| PluginSdkError::new("encode_error", err.to_string()))?;
                let mut delivered = 0_usize;
                for (sub_id, st) in &mut self.subscribers {
                    st.seq += 1;
                    ctx.lyrel
                        .emit_event(sub_id, payload.clone(), Some(st.seq))
                        .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                    delivered += 1;
                }
                Ok(json!({ "delivered": delivered, "snapshot": payload }))
            }
            other => Err(PluginSdkError::new(
                "method_not_found",
                format!("unknown method '{other}'"),
            )),
        }
    }

    fn subscribe<W: Write>(
        &mut self,
        ctx: &mut PluginContext<'_, W>,
        subscription_id: &str,
        method: &str,
        input: Option<Value>,
        _caller: &RpcCaller,
    ) -> Result<(), PluginSdkError> {
        match method {
            "host_monitor.stream" => {
                let mut cfg = self.effective_config(ctx.lyrel.settings());
                cfg.merge_json(input.as_ref());
                let snap = self.collect_snapshot(&cfg);
                let payload = serde_json::to_value(&snap)
                    .map_err(|err| PluginSdkError::new("encode_error", err.to_string()))?;
                self.subscribers
                    .insert(subscription_id.to_owned(), SubscriberState { seq: 0 });
                ctx.lyrel
                    .emit_event(subscription_id, payload, Some(0))
                    .map_err(|err| PluginSdkError::new("emit_failed", err.to_string()))?;
                Ok(())
            }
            other => Err(PluginSdkError::new(
                "subscription_not_found",
                format!("unknown subscription '{other}'"),
            )),
        }
    }

    fn unsubscribe<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        subscription_id: &str,
    ) -> Result<(), IpcFrameError> {
        self.subscribers.remove(subscription_id);
        Ok(())
    }

    fn on_hook<W: Write>(
        &mut self,
        _ctx: &mut PluginContext<'_, W>,
        _hook: PluginHookName,
        _payload: Value,
    ) -> Result<HookDecision, PluginSdkError> {
        Ok(HookDecision::Continue)
    }
}

fn main() {
    let mut server = PluginServer::new(HostMonitorPlugin::new());
    if let Err(err) = server.run_stdio() {
        eprintln!("host-monitor exited with error: {err}");
        std::process::exit(1);
    }
}
