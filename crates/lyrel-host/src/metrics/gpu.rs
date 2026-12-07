//! Whole-host GPU utilization from the OS's GPU engine performance counters (#374).
//!
//! Windows exposes per-process, per-engine GPU utilization through the
//! documented `GPU Engine` counter set — the same counters Task Manager
//! graphs (Microsoft documents the aggregation at
//! <https://devblogs.microsoft.com/directx/gpus-in-the-task-manager/>). Each
//! counter instance names one process on one physical engine, e.g.
//! `pid_12676_luid_0x00000000_0x00016ef1_phys_0_eng_4_engtype_copy`; the
//! per-process values of one physical engine sum to that engine's
//! utilization, so the whole host folds instances per physical engine and
//! reports the busiest engine. Taking the maximum single per-process sample
//! instead would report one process's share as the host's utilization.
//! Engine instances appear and vanish with the processes using them, so an
//! idle GPU reads as zero rather than as an error.
//!
//! Lyrel's per-process detail (#378) uses those same counters.

use lyrel_foundation::host::metrics::GpuDeviceSample;

/// The GPU part of one whole-host sample: a busiest-engine utilization
/// percentage plus optional per-device readings, or the reason the platform
/// could not supply one.
#[derive(Debug)]
pub(crate) enum GpuReading {
    Busy {
        busiest_percent: f32,
        devices: Vec<GpuDeviceSample>,
    },
    Unavailable(String),
}

/// Parse `nvidia-smi --query-gpu=index,uuid,name,utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits`.
/// Kept platform-independent so unit tests run on every OS.
#[cfg(any(target_os = "linux", test))]
fn parse_nvidia_smi_csv(stdout: &str) -> Vec<GpuDeviceSample> {
    let mut devices = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
        if parts.len() < 6 {
            continue;
        }
        let index = parts[0];
        let uuid = parts[1];
        let raw_name = parts[2];
        let Ok(util) = parts[3].parse::<f32>() else {
            continue;
        };
        if !util.is_finite() || util < 0.0 {
            continue;
        }
        let parse_mib = |raw: &str| -> Option<u64> {
            let mib = raw.parse::<f64>().ok()?;
            if !mib.is_finite() || mib < 0.0 {
                return None;
            }
            Some((mib * 1_048_576.0).round() as u64)
        };
        let memory_used_bytes = parse_mib(parts[4]);
        let memory_total_bytes = parse_mib(parts[5]).filter(|&total| total > 0);
        let id = if !uuid.is_empty() && !uuid.eq_ignore_ascii_case("[n/a]") {
            uuid.to_owned()
        } else {
            format!("gpu-{index}")
        };
        let name = if raw_name.is_empty() || raw_name.eq_ignore_ascii_case("[n/a]") {
            format!("GPU {index}")
        } else if !index.is_empty() {
            format!("GPU {index} · {raw_name}")
        } else {
            raw_name.to_owned()
        };
        devices.push(GpuDeviceSample {
            id,
            name,
            utilization_percent: util.clamp(0.0, 100.0),
            memory_used_bytes,
            memory_total_bytes,
        });
    }
    devices
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use lyrel_foundation::host::metrics::GpuDeviceSample;

    use super::{GpuReading, parse_nvidia_smi_csv};

    const NVIDIA_SMI_TIMEOUT: Duration = Duration::from_millis(1500);

    enum Backend {
        NvidiaSmi,
        DrmSysfs(Vec<DrmCard>),
        Unavailable(String),
    }

    struct DrmCard {
        id: String,
        name: String,
        busy_path: PathBuf,
        vram_used_path: PathBuf,
        vram_total_path: PathBuf,
    }

    pub(crate) struct GpuSampler {
        backend: Backend,
    }

    impl GpuSampler {
        pub(crate) fn open() -> Self {
            if let Ok(devices) = query_nvidia_smi()
                && !devices.is_empty()
            {
                return Self {
                    backend: Backend::NvidiaSmi,
                };
            }
            let drm_cards = discover_drm_cards();
            if !drm_cards.is_empty() {
                return Self {
                    backend: Backend::DrmSysfs(drm_cards),
                };
            }
            Self {
                backend: Backend::Unavailable(
                    "no supported GPU monitor found (nvidia-smi / DRM sysfs)".into(),
                ),
            }
        }

        pub(crate) fn sample(&mut self) -> GpuReading {
            match &self.backend {
                Backend::NvidiaSmi => match query_nvidia_smi() {
                    Ok(devices) if !devices.is_empty() => {
                        let busiest_percent = devices
                            .iter()
                            .map(|d| d.utilization_percent)
                            .fold(0.0_f32, f32::max);
                        GpuReading::Busy {
                            busiest_percent,
                            devices,
                        }
                    }
                    Ok(_) => GpuReading::Unavailable("nvidia-smi reported no GPUs".into()),
                    Err(reason) => GpuReading::Unavailable(reason),
                },
                Backend::DrmSysfs(cards) => {
                    let mut devices = Vec::with_capacity(cards.len());
                    for card in cards {
                        let Some(util) = read_u64_file(&card.busy_path) else {
                            continue;
                        };
                        let util = (util as f32).clamp(0.0, 100.0);
                        let memory_used_bytes = read_u64_file(&card.vram_used_path);
                        let memory_total_bytes =
                            read_u64_file(&card.vram_total_path).filter(|&t| t > 0);
                        devices.push(GpuDeviceSample {
                            id: card.id.clone(),
                            name: card.name.clone(),
                            utilization_percent: util,
                            memory_used_bytes,
                            memory_total_bytes,
                        });
                    }
                    if devices.is_empty() {
                        GpuReading::Unavailable("DRM GPU busy counters became unreadable".into())
                    } else {
                        let busiest_percent = devices
                            .iter()
                            .map(|d| d.utilization_percent)
                            .fold(0.0_f32, f32::max);
                        GpuReading::Busy {
                            busiest_percent,
                            devices,
                        }
                    }
                }
                Backend::Unavailable(reason) => GpuReading::Unavailable(reason.clone()),
            }
        }
    }

    fn query_nvidia_smi() -> Result<Vec<GpuDeviceSample>, String> {
        let mut child = Command::new("nvidia-smi")
            .args([
                "--query-gpu=index,uuid,name,utilization.gpu,memory.used,memory.total",
                "--format=csv,noheader,nounits",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| format!("nvidia-smi unavailable: {err}"))?;
        let deadline = Instant::now() + NVIDIA_SMI_TIMEOUT;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        return Err(format!("nvidia-smi exited with {status}"));
                    }
                    let mut stdout = String::new();
                    if let Some(mut out) = child.stdout.take() {
                        use std::io::Read as _;
                        let _ = out.read_to_string(&mut stdout);
                    }
                    return Ok(parse_nvidia_smi_csv(&stdout));
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("nvidia-smi timed out".into());
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("waiting for nvidia-smi failed: {err}"));
                }
            }
        }
    }

    fn discover_drm_cards() -> Vec<DrmCard> {
        let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
            return Vec::new();
        };
        let mut cards = Vec::new();
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(card_name) = file_name.to_str() else {
                continue;
            };
            let Some(rest) = card_name.strip_prefix("card") else {
                continue;
            };
            if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let device_dir = entry.path().join("device");
            let busy_path = device_dir.join("gpu_busy_percent");
            if read_u64_file(&busy_path).is_none() {
                continue;
            }
            let label = std::fs::read_to_string(device_dir.join("product_name"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .map(|model| format!("GPU {rest} · {model}"))
                .unwrap_or_else(|| format!("GPU {rest}"));
            cards.push(DrmCard {
                id: format!("drm-{card_name}"),
                name: label,
                busy_path,
                vram_used_path: device_dir.join("mem_info_vram_used"),
                vram_total_path: device_dir.join("mem_info_vram_total"),
            });
        }
        cards.sort_by(|a, b| a.id.cmp(&b.id));
        cards
    }

    fn read_u64_file(path: &Path) -> Option<u64> {
        std::fs::read_to_string(path).ok()?.trim().parse().ok()
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux::GpuSampler;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(crate) struct GpuSampler {
    _private: (),
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl GpuSampler {
    pub(crate) fn open() -> Self {
        Self { _private: () }
    }

    pub(crate) fn sample(&mut self) -> GpuReading {
        GpuReading::Unavailable(
            "GPU engine performance counters are not available on this platform".into(),
        )
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, c_char, c_int};

    use core_foundation::base::{CFAllocatorRef, TCFType as _, kCFAllocatorDefault};
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef, CFMutableDictionaryRef};
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;

    use lyrel_foundation::host::metrics::GpuDeviceSample;

    use super::GpuReading;

    type KernReturn = c_int;
    type MachPort = u32;
    type IoObject = u32;
    type IoIterator = IoObject;
    type IoRegistryEntry = IoObject;

    const KERN_SUCCESS: KernReturn = 0;
    const MACH_PORT_NULL: MachPort = 0;
    const IO_OBJECT_NULL: IoObject = 0;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
        fn IOServiceGetMatchingServices(
            main_port: MachPort,
            matching: CFMutableDictionaryRef,
            existing: *mut IoIterator,
        ) -> KernReturn;
        fn IOIteratorNext(iterator: IoIterator) -> IoObject;
        fn IORegistryEntryCreateCFProperties(
            entry: IoRegistryEntry,
            properties: *mut CFMutableDictionaryRef,
            allocator: CFAllocatorRef,
            options: u32,
        ) -> KernReturn;
        fn IOObjectRelease(object: IoObject) -> KernReturn;
    }

    struct OwnedIoObject(IoObject);

    impl Drop for OwnedIoObject {
        fn drop(&mut self) {
            if self.0 != IO_OBJECT_NULL {
                // SAFETY: `self.0` is an owned IOKit object handle returned by
                // `IOServiceGetMatchingServices` or `IOIteratorNext`.
                unsafe {
                    IOObjectRelease(self.0);
                }
            }
        }
    }

    pub(crate) struct GpuSampler {
        _private: (),
    }

    impl GpuSampler {
        pub(crate) fn open() -> Self {
            Self { _private: () }
        }

        pub(crate) fn sample(&mut self) -> GpuReading {
            match read_accelerator_utilization() {
                Ok((busiest_percent, devices)) => GpuReading::Busy {
                    busiest_percent,
                    devices,
                },
                Err(reason) => GpuReading::Unavailable(reason),
            }
        }
    }

    /// Read whole-host GPU utilization from macOS IOKit `IOAccelerator`
    /// `PerformanceStatistics` dictionaries, returning both the busiest
    /// accelerator and the per-device list when more than one GPU is present.
    fn read_accelerator_utilization() -> Result<(f32, Vec<GpuDeviceSample>), String> {
        const SERVICE_CLASS: &CStr = c"IOAccelerator";
        // SAFETY: `SERVICE_CLASS` is a NUL-terminated ASCII C string.
        let matching = unsafe { IOServiceMatching(SERVICE_CLASS.as_ptr()) };
        if matching.is_null() {
            return Err("creating the IOAccelerator matching dictionary failed".into());
        }

        let mut raw_iterator: IoIterator = IO_OBJECT_NULL;
        // SAFETY: `IOServiceGetMatchingServices` consumes one reference to
        // `matching` regardless of its return code and writes `raw_iterator`.
        let status =
            unsafe { IOServiceGetMatchingServices(MACH_PORT_NULL, matching, &mut raw_iterator) };
        if status != KERN_SUCCESS {
            return Err(format!(
                "querying IOAccelerator services failed (kern_return {status})"
            ));
        }
        let iterator = OwnedIoObject(raw_iterator);

        let mut busiest: Option<f64> = None;
        let mut devices = Vec::new();
        let mut index = 0usize;
        loop {
            // SAFETY: `iterator.0` is a live `io_iterator_t`.
            let raw_service = unsafe { IOIteratorNext(iterator.0) };
            if raw_service == IO_OBJECT_NULL {
                break;
            }
            let service = OwnedIoObject(raw_service);
            if let Some((utilization, mem_used, model)) = service_metrics(service.0) {
                busiest = Some(busiest.map_or(utilization, |best| best.max(utilization)));
                let name = match model {
                    Some(model) if !model.is_empty() => format!("GPU {index} · {model}"),
                    _ => format!("GPU {index}"),
                };
                devices.push(GpuDeviceSample {
                    id: format!("accel-{index}"),
                    name,
                    utilization_percent: utilization.clamp(0.0, 100.0) as f32,
                    memory_used_bytes: mem_used,
                    memory_total_bytes: None,
                });
                index += 1;
            }
        }

        match busiest {
            Some(utilization) => Ok((utilization.clamp(0.0, 100.0) as f32, devices)),
            None => Err("this host does not expose GPU accelerator statistics".into()),
        }
    }

    fn service_metrics(service: IoRegistryEntry) -> Option<(f64, Option<u64>, Option<String>)> {
        let mut raw_props: CFMutableDictionaryRef = std::ptr::null_mut();
        // SAFETY: `service` is a valid IOKit registry entry and `raw_props`
        // receives a newly retained CFMutableDictionary on `KERN_SUCCESS`.
        let status = unsafe {
            IORegistryEntryCreateCFProperties(service, &mut raw_props, kCFAllocatorDefault, 0)
        };
        if status != KERN_SUCCESS || raw_props.is_null() {
            return None;
        }
        // SAFETY: `IORegistryEntryCreateCFProperties` follows the Create Rule.
        let props: CFDictionary<CFString, core_foundation::base::CFType> =
            unsafe { CFDictionary::wrap_under_create_rule(raw_props as CFDictionaryRef) };

        let model = props
            .find(&CFString::from_static_string("model"))
            .and_then(|v| v.downcast::<CFString>())
            .map(|s| s.to_string());

        let stats_key = CFString::from_static_string("PerformanceStatistics");
        let stats_val = props.find(&stats_key)?;
        let stats_dict = stats_val.downcast::<CFDictionary>()?;
        // SAFETY: `PerformanceStatistics` keys are CFStrings and values are CFTypes.
        let stats: CFDictionary<CFString, core_foundation::base::CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(stats_dict.as_concrete_TypeRef()) };

        let read_num = |key: &'static str| {
            let cf_key = CFString::from_static_string(key);
            stats
                .find(&cf_key)?
                .downcast::<CFNumber>()
                .and_then(|num| num.to_f64())
                .filter(|v| v.is_finite() && *v >= 0.0)
        };

        let util = extract_utilization(read_num)?;
        let mem_used = read_num("vramUsedBytes")
            .or_else(|| read_num("Alloc system memory"))
            .map(|v| v.round() as u64);
        Some((util, mem_used, model))
    }

    /// Pick the headline GPU utilization percentage from an `IOAccelerator`'s
    /// `PerformanceStatistics` dictionary: `Device Utilization %` when present,
    /// otherwise the busier of `Renderer Utilization %` and `Tiler Utilization %`.
    fn extract_utilization(mut read: impl FnMut(&'static str) -> Option<f64>) -> Option<f64> {
        if let Some(device) = read("Device Utilization %") {
            return Some(device);
        }
        let renderer = read("Renderer Utilization %");
        let tiler = read("Tiler Utilization %");
        match (renderer, tiler) {
            (Some(r), Some(t)) => Some(r.max(t)),
            (Some(r), None) => Some(r),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn extract_utilization_prefers_device_then_falls_back_to_renderer_or_tiler() {
            let full = |key: &str| match key {
                "Device Utilization %" => Some(18.0),
                "Renderer Utilization %" => Some(42.0),
                "Tiler Utilization %" => Some(7.0),
                _ => None,
            };
            assert_eq!(extract_utilization(full), Some(18.0));

            let fallback = |key: &str| match key {
                "Renderer Utilization %" => Some(12.0),
                "Tiler Utilization %" => Some(29.0),
                _ => None,
            };
            assert_eq!(extract_utilization(fallback), Some(29.0));

            assert_eq!(extract_utilization(|_| None), None);
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use macos::GpuSampler;

#[cfg(windows)]
mod windows {
    use std::collections::{BTreeMap, BTreeSet, HashMap};

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_NO_COUNTER, PDH_CSTATUS_NO_OBJECT,
        PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_HCOUNTER,
        PDH_HQUERY, PDH_MORE_DATA, PDH_NO_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
        PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    };

    use lyrel_foundation::host::metrics::GpuDeviceSample;

    use super::GpuReading;
    use lyrel_foundation::host::lyrel_usage::ProcessMetricUnavailable;

    /// `GPU Engine(*)\Utilization Percentage` in the English counter
    /// database, so the sampler works on localized Windows too.
    const GPU_ENGINE_COUNTER: &str = "\\GPU Engine(*)\\Utilization Percentage";
    /// `GPU Adapter Memory(*)\Dedicated Usage` reports per-adapter dedicated
    /// VRAM consumption keyed by `luid_..._phys_N`.
    const GPU_ADAPTER_MEM_COUNTER: &str = "\\GPU Adapter Memory(*)\\Dedicated Usage";

    pub(crate) struct GpuSampler {
        /// `None` once opening proved the host has no GPU engine counters.
        query: Option<Query>,
        unsupported: Option<String>,
        /// Adapter keys seen so far, so an idle adapter stays selectable.
        known_adapters: std::sync::Mutex<BTreeSet<String>>,
    }

    impl GpuSampler {
        pub(crate) fn open() -> Self {
            match Query::open() {
                Ok(query) => Self {
                    query: Some(query),
                    unsupported: None,
                    known_adapters: std::sync::Mutex::new(BTreeSet::new()),
                },
                Err(error) => {
                    let reason = match error {
                        OpenError::Unsupported(reason) | OpenError::Failed(reason) => reason,
                    };
                    Self {
                        query: None,
                        unsupported: Some(reason),
                        known_adapters: std::sync::Mutex::new(BTreeSet::new()),
                    }
                }
            }
        }

        pub(crate) fn sample(&self) -> GpuReading {
            let query = match self.query.as_ref() {
                Some(query) => query,
                None => {
                    return GpuReading::Unavailable(
                        self.unsupported
                            .clone()
                            .unwrap_or_else(|| "GPU sampling is unavailable".into()),
                    );
                }
            };
            if let Err(reason) = query.collect() {
                return GpuReading::Unavailable(reason);
            }
            let rows = match query.rows() {
                Ok(rows) => rows,
                Err(reason) => return GpuReading::Unavailable(reason),
            };
            let mem_by_adapter = query.adapter_memory_bytes();
            let busiest_percent = busiest_engine(&rows);
            let mut per_adapter = per_adapter_utilization(&rows);
            for adapter in mem_by_adapter.keys() {
                per_adapter.entry(adapter.clone()).or_insert(0.0);
            }
            let mut known = self
                .known_adapters
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            for adapter in per_adapter.keys() {
                known.insert(adapter.clone());
            }
            let devices: Vec<GpuDeviceSample> = known
                .iter()
                .enumerate()
                .map(|(ix, adapter_id)| GpuDeviceSample {
                    id: adapter_id.clone(),
                    name: format!("GPU {ix}"),
                    utilization_percent: per_adapter.get(adapter_id).copied().unwrap_or(0.0),
                    memory_used_bytes: mem_by_adapter.get(adapter_id).copied(),
                    memory_total_bytes: None,
                })
                .collect();
            GpuReading::Busy {
                busiest_percent,
                devices,
            }
        }

        fn rows(&self) -> Result<Vec<EngineRow>, String> {
            let query = self.query.as_ref().ok_or_else(|| {
                self.unsupported
                    .clone()
                    .unwrap_or_else(|| "GPU sampling is unavailable".into())
            })?;
            query.collect()?;
            query.rows()
        }

        pub(crate) fn process_engines(
            &self,
            pid: u32,
        ) -> Result<Vec<(String, f32)>, ProcessMetricUnavailable> {
            if self.query.is_none() {
                return Err(ProcessMetricUnavailable::Unsupported);
            }
            let rows = self
                .rows()
                .map_err(|_| ProcessMetricUnavailable::CounterReadFailed)?;
            Ok(rows
                .into_iter()
                .filter_map(|row| {
                    (row.pid == pid && row.percent > 0.)
                        .then(|| (row.engine, row.percent.clamp(0., 100.) as f32))
                })
                .collect())
        }
    }

    /// One parsed GPU engine counter row: the process that owns the share,
    /// the physical engine it belongs to (everything after `pid_<n>_`), and
    /// that process's percentage of the engine.
    #[derive(Clone, Debug, PartialEq)]
    struct EngineRow {
        pid: u32,
        engine: String,
        percent: f64,
    }

    /// Split `pid_<pid>_<engine…>` into the process id and the physical
    /// engine key. Instances that do not follow the documented naming (none
    /// observed on real hardware, which reports every instance per-process)
    /// are skipped rather than misparsed.
    fn split_instance(name: &str) -> Option<(u32, &str)> {
        let rest = name.strip_prefix("pid_")?;
        let split = rest.find('_')?;
        let pid = rest[..split].parse().ok()?;
        Some((pid, &rest[split + 1..]))
    }

    /// Extract the physical adapter prefix (`luid_..._phys_<n>`) from an engine
    /// key (`luid_..._phys_<n>_eng_<m>_...`) or an adapter memory instance name.
    fn adapter_key(engine_or_instance: &str) -> Option<&str> {
        if let Some(idx) = engine_or_instance.find("_eng_") {
            return Some(&engine_or_instance[..idx]);
        }
        engine_or_instance
            .starts_with("luid_")
            .then_some(engine_or_instance)
    }

    /// Fold per-process rows the way Task Manager's headline GPU number does:
    /// per-process values of one physical engine sum to the engine's
    /// utilization, and the whole host reads as the busiest engine.
    fn busiest_engine(rows: &[EngineRow]) -> f32 {
        let mut per_engine: HashMap<&str, f64> = HashMap::new();
        for row in rows {
            *per_engine.entry(row.engine.as_str()).or_default() += row.percent;
        }
        per_engine
            .values()
            .fold(0.0_f64, |busiest, &utilization| busiest.max(utilization))
            .clamp(0.0, 100.0) as f32
    }

    /// Fold per-process rows per physical adapter (`luid_..._phys_<n>`), taking
    /// each adapter's busiest physical engine.
    fn per_adapter_utilization(rows: &[EngineRow]) -> BTreeMap<String, f32> {
        let mut per_engine: HashMap<&str, f64> = HashMap::new();
        for row in rows {
            *per_engine.entry(row.engine.as_str()).or_default() += row.percent;
        }
        let mut per_adapter: BTreeMap<String, f64> = BTreeMap::new();
        for (engine, utilization) in per_engine {
            let Some(adapter) = adapter_key(engine) else {
                continue;
            };
            let entry = per_adapter.entry(adapter.to_owned()).or_insert(0.0);
            *entry = entry.max(utilization);
        }
        per_adapter
            .into_iter()
            .map(|(k, v)| (k, v.clamp(0.0, 100.0) as f32))
            .collect()
    }

    /// A primed PDH query over the wildcard GPU engine counter. Primed means
    /// one collection already happened at open time: the utilization counter
    /// is a delta, and without a baseline the first read would be garbage —
    /// exactly like the CPU sampler's first refresh.
    struct Query {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
        mem_counter: Option<PDH_HCOUNTER>,
    }

    // SAFETY: the process-local query is owned by one sampler and every use
    // is serialized by the owning mutex. Drop closes the handle once.
    unsafe impl Send for Query {}

    impl Query {
        fn open() -> Result<Self, OpenError> {
            let path: Vec<u16> = GPU_ENGINE_COUNTER
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mem_path: Vec<u16> = GPU_ADAPTER_MEM_COUNTER
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            unsafe {
                // The query reads the live performance data (no log file),
                // so the data source is NULL; the counter path goes to the
                // counter-add call below.
                let mut query = std::ptr::null_mut();
                let status = PdhOpenQueryW(std::ptr::null(), 0, &mut query);
                if status != ERROR_SUCCESS {
                    return Err(OpenError::Failed(format!(
                        "opening the GPU counter query failed (PDH status {status:#010X})"
                    )));
                }
                let mut this = Self {
                    query,
                    counter: std::ptr::null_mut(),
                    mem_counter: None,
                };
                let status = PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut this.counter);
                if status != ERROR_SUCCESS {
                    return Err(missing_counter_reason(status));
                }
                let mut mem_counter = std::ptr::null_mut();
                if PdhAddEnglishCounterW(query, mem_path.as_ptr(), 0, &mut mem_counter)
                    == ERROR_SUCCESS
                {
                    this.mem_counter = Some(mem_counter);
                }
                let status = PdhCollectQueryData(this.query);
                if status != ERROR_SUCCESS && status != PDH_NO_DATA {
                    let reason =
                        format!("priming the GPU counter query failed (PDH status {status:#010X})");
                    return Err(OpenError::Failed(reason));
                }
                Ok(this)
            }
        }

        fn collect(&self) -> Result<(), String> {
            // SAFETY: `self.query` is a live PDH query handle opened in
            // `open` and closed only in `drop`.
            let status = unsafe { PdhCollectQueryData(self.query) };
            match status {
                ERROR_SUCCESS => Ok(()),
                // No engine instances exist right now — every engine is idle.
                PDH_NO_DATA => Ok(()),
                _ => Err(format!(
                    "collecting GPU engine counters failed (PDH status {status:#010X})"
                )),
            }
        }

        /// Read and validate the current counter array. A hard read error
        /// propagates — a failed sample must not masquerade as an idle GPU.
        fn rows(&self) -> Result<Vec<EngineRow>, String> {
            Ok(read_counter_rows(self.counter)?
                .into_iter()
                .filter_map(|(name, value)| {
                    let (pid, engine) = split_instance(&name)?;
                    Some(EngineRow {
                        pid,
                        engine: engine.to_owned(),
                        percent: value,
                    })
                })
                .collect())
        }

        /// Best-effort per-adapter dedicated VRAM usage in bytes.
        fn adapter_memory_bytes(&self) -> BTreeMap<String, u64> {
            let Some(counter) = self.mem_counter else {
                return BTreeMap::new();
            };
            let Ok(rows) = read_counter_rows(counter) else {
                return BTreeMap::new();
            };
            let mut out = BTreeMap::new();
            for (name, value) in rows {
                if let Some(adapter) = adapter_key(&name) {
                    out.insert(adapter.to_owned(), value.round() as u64);
                }
            }
            out
        }
    }

    impl Drop for Query {
        fn drop(&mut self) {
            // SAFETY: the handle is opened exactly once in `open` and this
            // drop runs at most once.
            unsafe {
                PdhCloseQuery(self.query);
            }
        }
    }

    /// Why a query could not be opened: the platform simply has no GPU
    /// engine counters to read, or the counter query itself failed.
    enum OpenError {
        Unsupported(String),
        Failed(String),
    }

    /// Translate a counter-add failure into the kind of open error it was.
    /// Missing object/counter means the host (or its GPU stack) does not
    /// expose the engine counter set; anything else stays a raw PDH status.
    fn missing_counter_reason(status: u32) -> OpenError {
        match status {
            PDH_CSTATUS_NO_OBJECT | PDH_CSTATUS_NO_COUNTER => OpenError::Unsupported(
                "this host does not expose GPU engine performance counters".into(),
            ),
            _ => OpenError::Failed(format!(
                "adding the GPU engine counter failed (PDH status {status:#010X})"
            )),
        }
    }

    /// Read the wildcard counter as (instance name, cooked percent) pairs,
    /// keeping only items whose cooked value is valid, finite and
    /// non-negative. An idle GPU yields an empty vec (either no instances or
    /// `PDH_NO_DATA`), never an error.
    fn read_counter_rows(counter: PDH_HCOUNTER) -> Result<Vec<(String, f64)>, String> {
        let mut size = 0u32;
        let mut count = 0u32;
        // SAFETY: `counter` is a live counter handle; the null buffer is the
        // documented size probe and writes only `size`/`count`.
        let probe = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                std::ptr::null_mut(),
            )
        };
        match probe {
            PDH_NO_DATA => return Ok(Vec::new()),
            ERROR_SUCCESS if size == 0 => return Ok(Vec::new()),
            PDH_MORE_DATA if size > 0 => {}
            status => {
                return Err(format!(
                    "sizing the GPU engine counter array failed (PDH status {status:#010X})"
                ));
            }
        }
        // Item layout is two 8-byte words; a u64 vec keeps the buffer aligned.
        let mut buffer = vec![0u64; (size as usize) / 8 + 2];
        let status = unsafe {
            // SAFETY: the buffer is `size` bytes (rounded up to the item
            // stride) and aligned for the item struct.
            PdhGetFormattedCounterArrayW(
                counter,
                PDH_FMT_DOUBLE,
                &mut size,
                &mut count,
                buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
            )
        };
        if status == PDH_NO_DATA {
            return Ok(Vec::new());
        }
        if status != ERROR_SUCCESS {
            return Err(format!(
                "reading the GPU engine counter values failed (PDH status {status:#010X})"
            ));
        }
        let mut rows = Vec::with_capacity(count as usize);
        // SAFETY: PDH filled `count` consecutive items inside `buffer`.
        let items = unsafe {
            std::slice::from_raw_parts(
                buffer.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                count as usize,
            )
        };
        for item in items {
            if !matches!(
                item.FmtValue.CStatus,
                PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
            ) {
                continue;
            }
            let value = unsafe { item.FmtValue.Anonymous.doubleValue };
            if !value.is_finite() || value < 0.0 {
                continue;
            }
            let name = read_wide(item.szName.cast_const());
            rows.push((name, value));
        }
        Ok(rows)
    }

    fn read_wide(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        // SAFETY: PDH returns NUL-terminated instance names.
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        // SAFETY: `len` covers exactly the name's code units.
        let units = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf16_lossy(units)
    }

    /// Real-device probe for the GPU fold: prints the busiest-engine host
    /// reading and the hottest per-process rows from the actual counters.
    /// Not a CI case — CI hosts may have no GPU — run it explicitly on
    /// hardware with a GPU.
    #[test]
    #[ignore = "probes the real GPU counters; run explicitly on GPU hardware"]
    fn real_device_probe_prints_host_fold_and_process_rows() {
        // The utilization counter is a delta: like the production sampler,
        // give the priming collect a real second of engine time before
        // reading a value.
        let sampler = GpuSampler::open();
        std::thread::sleep(std::time::Duration::from_millis(1_100));
        let reading = sampler.sample();
        let GpuReading::Busy {
            busiest_percent: host,
            ..
        } = reading
        else {
            panic!("this machine should expose GPU engine counters: {reading:?}");
        };
        let mut rows = sampler.rows().expect("native process GPU rows");
        rows.sort_by(|a, b| b.percent.total_cmp(&a.percent));
        eprintln!("host GPU utilization: {host}%");
        eprintln!("per-process rows: {}", rows.len());
        for row in rows.iter().take(10) {
            eprintln!("pid={} engine={} {:.2}%", row.pid, row.engine, row.percent);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn row(pid: u32, engine: &str, percent: f64) -> EngineRow {
            EngineRow {
                pid,
                engine: engine.into(),
                percent,
            }
        }

        #[test]
        fn instance_names_split_into_pid_and_physical_engine() {
            let (pid, engine) =
                split_instance("pid_12676_luid_0x00000000_0x00016ef1_phys_0_eng_4_engtype_copy")
                    .expect("a real counter instance splits");
            assert_eq!(pid, 12676);
            assert_eq!(
                engine,
                "luid_0x00000000_0x00016ef1_phys_0_eng_4_engtype_copy"
            );
            // Engine types carry their own suffixes, e.g. `security_1`.
            let (pid, engine) =
                split_instance("pid_4_luid_0x00000000_0x00016ef1_phys_0_eng_15_engtype_security_1")
                    .expect("an underscored engine type still splits");
            assert_eq!(pid, 4);
            assert!(engine.ends_with("engtype_security_1"));
            assert_eq!(split_instance("total"), None);
            assert_eq!(
                split_instance("pid_notanumber_luid_0_phys_0_eng_0_engtype_3d"),
                None
            );
        }

        #[test]
        fn host_utilization_folds_pids_per_engine_and_picks_the_busiest() {
            let rows = [
                row(100, "luid_a_phys_0_eng_0_engtype_3d", 30.0),
                row(200, "luid_a_phys_0_eng_0_engtype_3d", 25.0),
                row(300, "luid_a_phys_0_eng_1_engtype_copy", 10.0),
                row(400, "luid_b_phys_0_eng_0_engtype_3d", 12.5),
            ];
            // eng_0 of luid_a sums its two processes to 55 and is busiest.
            assert_eq!(busiest_engine(&rows), 55.0);
        }

        #[test]
        fn the_host_reading_is_not_a_single_pids_share() {
            // One process dominates one engine while another engine idles at
            // zero: the busiest engine is the dominated engine's full sum,
            // not any per-process maximum from elsewhere.
            let rows = [
                row(900, "luid_a_phys_0_eng_0_engtype_3d", 2.0),
                row(901, "luid_a_phys_0_eng_0_engtype_3d", 3.0),
                row(902, "luid_a_phys_0_eng_1_engtype_copy", 0.0),
            ];
            assert_eq!(busiest_engine(&rows), 5.0);
            // With no rows at all the GPU is idle, not failed.
            assert_eq!(busiest_engine(&[]), 0.0);
        }
    }
}

#[cfg(windows)]
pub(crate) use windows::GpuSampler;

#[cfg(all(test, target_os = "macos"))]
mod macos_gpu_tests {
    use super::*;

    /// Runs on every macOS host including virtualized CI runners that have no
    /// `IOAccelerator` `PerformanceStatistics`: the sampler must return either
    /// a bounded percentage or an explicit unavailability reason.
    #[test]
    fn macos_gpu_sampler_reports_bounded_percent_or_reason() {
        let mut sampler = GpuSampler::open();
        match sampler.sample() {
            GpuReading::Busy {
                busiest_percent: percent,
                ..
            } => {
                assert!(
                    percent.is_finite() && (0.0..=100.0).contains(&percent),
                    "macOS GPU utilization out of range: {percent}"
                );
            }
            GpuReading::Unavailable(reason) => {
                assert!(
                    !reason.trim().is_empty(),
                    "unavailable GPU reading must explain why"
                );
            }
        }
    }

    /// Real-device probe for macOS `IOAccelerator` GPU counters. Not a CI case
    /// — virtualized macOS CI runners may not expose `PerformanceStatistics` —
    /// run explicitly on physical macOS GPU hardware.
    #[test]
    #[ignore = "probes real IOAccelerator GPU counters; run explicitly on physical macOS GPU hardware"]
    fn macos_gpu_sampler_returns_utilization() {
        let mut sampler = GpuSampler::open();
        let reading = sampler.sample();
        let GpuReading::Busy {
            busiest_percent: percent,
            ..
        } = reading
        else {
            panic!("macOS GPU sampler should return Busy utilization, got: {reading:?}");
        };
        assert!(
            percent.is_finite() && (0.0..=100.0).contains(&percent),
            "macOS GPU utilization out of range: {percent}"
        );
    }
}

#[cfg(test)]
mod nvidia_parse_tests {
    use super::*;

    #[test]
    fn parses_multi_gpu_nvidia_smi_csv() {
        let csv = "\
0, GPU-aaaa-1111, NVIDIA A100-SXM4-80GB, 68, 43120, 81920
1, GPU-bbbb-2222, NVIDIA A100-SXM4-80GB, 0, 2, 81920
2, [N/A], Generic GPU, 15.5, [N/A], [N/A]
";
        let gpus = parse_nvidia_smi_csv(csv);
        assert_eq!(gpus.len(), 3);
        assert_eq!(gpus[0].id, "GPU-aaaa-1111");
        assert_eq!(gpus[0].name, "GPU 0 · NVIDIA A100-SXM4-80GB");
        assert_eq!(gpus[0].utilization_percent, 68.0);
        assert_eq!(gpus[0].memory_used_bytes, Some(43_120 * 1_048_576));
        assert_eq!(gpus[0].memory_total_bytes, Some(81_920 * 1_048_576));
        assert_eq!(gpus[1].id, "GPU-bbbb-2222");
        assert_eq!(gpus[1].utilization_percent, 0.0);
        assert_eq!(gpus[2].id, "gpu-2");
        assert_eq!(gpus[2].memory_used_bytes, None);
        assert_eq!(gpus[2].memory_total_bytes, None);
    }
}
