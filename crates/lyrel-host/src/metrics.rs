//! Whole-host sampling owned by the daemon's native Host, not a terminal/GUI.
//!
//! The wire values live in `lyrel-protocol`; this crate owns the sampler and
//! injects it into the full local Host at construction. Requests share one
//! sampler per server process. CPU, RAM, GPU and network counters are read
//! on demand without a polling thread.
use std::io;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sysinfo::{MemoryRefreshKind, System};

pub use lyrel_foundation::host::metrics::*;

pub(super) mod gpu;
pub(crate) mod network;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const IDLE_RESET: Duration = Duration::from_secs(10);

struct Sampler {
    system: System,
    gpu: gpu::GpuSampler,
    network: network::Sampler,
    snapshot: HostMetrics,
    refreshed: Instant,
}

pub(crate) fn sample_local() -> io::Result<HostMetrics> {
    static SAMPLER: LazyLock<Mutex<Option<Sampler>>> = LazyLock::new(|| Mutex::new(None));
    let mut shared = SAMPLER
        .lock()
        .map_err(|_| io::Error::other("whole-host sampler failed"))?;
    let now = Instant::now();
    if shared
        .as_ref()
        .is_none_or(|sampler| now.duration_since(sampler.refreshed) > IDLE_RESET)
    {
        let mut system = System::new().map_err(system_error)?;
        let hostname = System::host_name().map_err(system_error)?;
        if hostname.is_empty() {
            return Err(io::Error::other("host name is unavailable"));
        }
        // The first CPU refresh is a baseline, not a measurement of current use.
        system.refresh_cpu_usage();
        *shared = Some(Sampler {
            system,
            gpu: gpu::GpuSampler::open(),
            network: network::Sampler::new(now),
            snapshot: HostMetrics::new(
                hostname,
                crate::host_instance(),
                MetricsState::Waiting,
            ),
            refreshed: now,
        });
    }
    let sampler = shared
        .as_mut()
        .ok_or_else(|| io::Error::other("whole-host sampler is unavailable"))?;
    if now.duration_since(sampler.refreshed) >= SAMPLE_INTERVAL {
        sampler.system.refresh_cpu_usage();
        sampler
            .system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let cpu = sampler.system.global_cpu_usage();
        let total = sampler.system.total_memory();
        let used = sampler.system.used_memory();
        // sysinfo 0.40.1 refresh methods return (), so validate the exposed data.
        // Unsupported platforms already fail System::new() instead of yielding zeros.
        let state = if sampler.system.cpus().is_empty()
            || total == 0
            || used > total
            || !cpu.is_finite()
            || !(0.0..=100.0).contains(&cpu)
        {
            MetricsState::Unavailable(
                "the host OS did not return valid whole-machine CPU/RAM data".into(),
            )
        } else {
            let sample = HostSample::new(
                cpu,
                used,
                total,
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
            );
            // A missing GPU reading downgrades only the GPU slot; the CPU
            // and RAM numbers above stay on screen.
            let sample = match sampler.gpu.sample() {
                gpu::GpuReading::Busy {
                    busiest_percent,
                    devices,
                } => sample.with_gpu(busiest_percent).with_gpus(devices),
                gpu::GpuReading::Unavailable(reason) => sample.with_gpu_unavailable(reason),
            };
            let sample = match sampler.network.sample(now) {
                Some(throughput) => sample.with_network(throughput),
                None => sample,
            };
            MetricsState::Sample(sample)
        };
        sampler.snapshot.set_state(state);
        sampler.refreshed = now;
    }
    Ok(sampler.snapshot.clone())
}

fn system_error(error: sysinfo::Error) -> io::Error {
    let kind = match &error {
        sysinfo::Error::Unsupported => io::ErrorKind::Unsupported,
        sysinfo::Error::Io(error) => error.kind(),
        sysinfo::Error::Other(_) => io::ErrorKind::Other,
    };
    io::Error::new(kind, error)
}

const MAX_HOST_PROCS: usize = 200;

struct ProcsSampler {
    system: System,
    snapshot: lyrel_foundation::host::procs::HostProcs,
    refreshed: Instant,
}

/// Sample top whole-host processes on demand, keeping one `sysinfo::System`
/// across calls so per-process CPU percentages reflect delta usage.
pub(crate) fn sample_local_procs() -> io::Result<lyrel_foundation::host::procs::HostProcs> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate};

    static PROCS_SAMPLER: LazyLock<Mutex<Option<ProcsSampler>>> =
        LazyLock::new(|| Mutex::new(None));
    let mut shared = PROCS_SAMPLER
        .lock()
        .map_err(|_| io::Error::other("host process sampler failed"))?;
    let now = Instant::now();
    let refresh_kind = ProcessRefreshKind::nothing().with_cpu().with_memory();
    if shared
        .as_ref()
        .is_none_or(|sampler| now.duration_since(sampler.refreshed) > IDLE_RESET)
    {
        let mut system = System::new().map_err(system_error)?;
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
        let snapshot = collect_host_procs(&system);
        *shared = Some(ProcsSampler {
            system,
            snapshot,
            refreshed: now,
        });
    }
    let sampler = shared
        .as_mut()
        .ok_or_else(|| io::Error::other("host process sampler is unavailable"))?;
    if now.duration_since(sampler.refreshed) >= SAMPLE_INTERVAL {
        sampler
            .system
            .refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
        sampler.snapshot = collect_host_procs(&sampler.system);
        sampler.refreshed = now;
    }
    Ok(sampler.snapshot.clone())
}

fn collect_host_procs(system: &System) -> lyrel_foundation::host::procs::HostProcs {
    use lyrel_foundation::host::procs::{HostProcEntry, HostProcs};

    let mut rows: Vec<(u32, String, f32, u64)> = system
        .processes()
        .iter()
        .filter_map(|(&pid, proc_info)| {
            let pid_u32 = pid.as_u32();
            if pid_u32 == 0 {
                return None;
            }
            let name = proc_info.name().to_string_lossy().into_owned();
            if name.is_empty() {
                return None;
            }
            let cpu = proc_info.cpu_usage();
            let cpu = if cpu.is_finite() && cpu >= 0.0 {
                cpu
            } else {
                0.0
            };
            let rss = proc_info.memory();
            Some((pid_u32, name, cpu, rss))
        })
        .collect();

    rows.sort_by(|a, b| {
        b.2.partial_cmp(&a.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.3.cmp(&a.3))
            .then_with(|| a.0.cmp(&b.0))
    });
    rows.truncate(MAX_HOST_PROCS);

    let procs = rows
        .into_iter()
        .map(|(pid, name, cpu_percent, rss)| {
            let started = system
                .process(sysinfo::Pid::from_u32(pid))
                .map(|p| p.start_time())
                .filter(|&t| t > 0);
            HostProcEntry {
                pid,
                name,
                cpu_percent,
                rss,
                started,
            }
        })
        .collect();
    HostProcs { procs }
}

pub(crate) fn end_local_host_process(
    _target: lyrel_foundation::host::procs::ProcIdentity,
) -> io::Result<lyrel_foundation::host::procs::EndProcessOutcome> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "host process termination is routed through lyrel-runtime",
    ))
}
