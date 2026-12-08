//! Live whole-host metrics sampler (CPU, RAM, GPU, Network, Disk, Processes,
//! Lyrel Usage) powering the titlebar metrics capsule (with `main`-exact
//! micro-sparklines) and Activity Monitor tool panel.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, Context, ElementId, FontWeight, Hsla, Render, SharedString, Window, div, fill,
    prelude::*, px, rems,
};
use lyrel_foundation::host::SharedHost;
use lyrel_foundation::host::disk::DiskUsage;
use lyrel_foundation::host::lyrel_usage::LyrelUsage;
use lyrel_foundation::host::metrics::{HostMetrics, HostSample, MetricsState};
use lyrel_foundation::host::procs::HostProcs;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};

use crate::ui::window_chrome::METRICS_GROUP_GAP_REM;

const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_SAMPLES: usize = 3600;
const TITLEBAR_BUCKETS: usize = 24;
const CPU_COL_W: f32 = 57.;
const RAM_COL_W: f32 = 78.;
const GPU_COL_W: f32 = 57.;
const COL_GAP: f32 = 6.;
const CAPSULE_PAD: f32 = 10.;

#[derive(Clone, Debug, Default)]
pub(crate) struct MetricsSnapshot {
    pub(crate) hostname: String,
    pub(crate) cpu_percent: Option<f32>,
    pub(crate) ram_used_bytes: Option<u64>,
    pub(crate) ram_total_bytes: Option<u64>,
    pub(crate) gpu_percent: Option<f32>,
    pub(crate) gpu_vram_used: Option<u64>,
    pub(crate) gpu_vram_total: Option<u64>,
    pub(crate) gpu_name: Option<String>,
    pub(crate) net_rx_bps: Option<u64>,
    pub(crate) net_tx_bps: Option<u64>,
    pub(crate) cpu_history: VecDeque<f32>,
    pub(crate) ram_history: VecDeque<f32>,
    pub(crate) gpu_history: VecDeque<f32>,
    pub(crate) net_history: VecDeque<f32>,
    pub(crate) disk: Option<DiskUsage>,
    pub(crate) procs: Option<HostProcs>,
    pub(crate) lyrel_usage: Option<LyrelUsage>,
}

impl MetricsSnapshot {
    pub(crate) fn detail_tooltip(&self) -> String {
        let mut parts = Vec::new();
        if !self.hostname.is_empty() {
            parts.push(self.hostname.clone());
        }
        if let Some(cpu) = self.cpu_percent {
            parts.push(format!("CPU {:.0}%", cpu.round()));
        }
        if let (Some(used), Some(total)) = (self.ram_used_bytes, self.ram_total_bytes) {
            parts.push(format!(
                "{} {} / {}",
                t(L10nKey::HostMetricsRam),
                format_bytes_gb(used),
                format_bytes_gb(total)
            ));
        }
        if let Some(gpu) = self.gpu_percent {
            parts.push(format!("GPU {:.0}%", gpu.round()));
        }
        if parts.is_empty() {
            t(L10nKey::PanelMonitorTitle).to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

pub(crate) struct HostMetricsSampler {
    snapshot: MetricsSnapshot,
    host: std::sync::Arc<std::sync::Mutex<SharedHost>>,
    cwd: std::sync::Arc<std::sync::Mutex<PathBuf>>,
    monitor_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    disk_dirty: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl HostMetricsSampler {
    pub(crate) fn new(host: SharedHost, cwd: PathBuf, cx: &mut Context<Self>) -> Self {
        let host_shared = std::sync::Arc::new(std::sync::Mutex::new(host));
        let host_bg = host_shared.clone();
        let cwd_shared = std::sync::Arc::new(std::sync::Mutex::new(cwd));
        let cwd_bg = cwd_shared.clone();
        let monitor_open = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let monitor_bg = monitor_open.clone();
        let disk_dirty = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let disk_dirty_bg = disk_dirty.clone();
        cx.spawn(async move |this, cx| {
            let mut tick: u64 = 0;
            loop {
                let h = host_bg
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| lyrel_host::local::shared());
                let dir = cwd_bg
                    .lock()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| PathBuf::from("."));
                let is_open = monitor_bg.load(std::sync::atomic::Ordering::Relaxed);
                let want_disk =
                    is_open && disk_dirty_bg.swap(false, std::sync::atomic::Ordering::AcqRel);
                let fetch_procs = is_open && tick.is_multiple_of(2);
                let fetch_lyrel = is_open && tick.is_multiple_of(3);
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let metrics = h.host_metrics().ok();
                        let disk = if want_disk {
                            h.disk_usage(&dir).ok()
                        } else {
                            None
                        };
                        let procs = if fetch_procs {
                            h.host_procs().ok()
                        } else {
                            None
                        };
                        let lyrel_usage = if fetch_lyrel {
                            h.lyrel_usage().ok()
                        } else {
                            None
                        };
                        (metrics, disk, procs, lyrel_usage)
                    })
                    .await;

                if this
                    .update(cx, |this, cx| {
                        this.ingest(result.0, result.1, result.2, result.3);
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
                tick = tick.wrapping_add(1);
                cx.background_executor().timer(SAMPLE_INTERVAL).await;
            }
        })
        .detach();

        Self {
            snapshot: MetricsSnapshot::default(),
            host: host_shared,
            cwd: cwd_shared,
            monitor_open,
            disk_dirty,
        }
    }

    pub(crate) fn set_cwd(&mut self, cwd: PathBuf) {
        if let Ok(mut guard) = self.cwd.lock()
            && *guard != cwd
        {
            *guard = cwd;
            self.disk_dirty
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn set_host(&mut self, host: SharedHost) {
        let next_id = host.id();
        if let Ok(mut guard) = self.host.lock()
            && guard.id() != next_id
        {
            *guard = host;
            self.snapshot = MetricsSnapshot::default();
            self.disk_dirty
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn set_monitor_open(&self, open: bool) {
        let prev = self
            .monitor_open
            .swap(open, std::sync::atomic::Ordering::AcqRel);
        if open && !prev {
            self.disk_dirty
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }

    pub(crate) fn end_process(&self, pid: u32, started: Option<u64>) -> std::io::Result<()> {
        let host = self
            .host
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| lyrel_host::local::shared());
        let target = lyrel_foundation::host::procs::ProcIdentity { pid, started };
        crate::ui::off_ui_thread(move || host.host_end_process(target).map(|_| ()))
    }

    #[allow(dead_code)]
    pub(crate) fn host(&self) -> SharedHost {
        self.host
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|_| lyrel_host::local::shared())
    }

    pub(crate) fn snapshot(&self) -> &MetricsSnapshot {
        &self.snapshot
    }

    fn ingest(
        &mut self,
        metrics: Option<HostMetrics>,
        disk: Option<DiskUsage>,
        procs: Option<HostProcs>,
        lyrel_usage: Option<LyrelUsage>,
    ) {
        if let Some(m) = metrics {
            self.snapshot.hostname = m.hostname().to_owned();
            if let MetricsState::Sample(sample) = m.state() {
                self.push_sample(sample);
            }
        }
        if let Some(d) = disk {
            self.snapshot.disk = Some(d);
        }
        if let Some(p) = procs {
            self.snapshot.procs = Some(p);
        }
        if let Some(u) = lyrel_usage {
            self.snapshot.lyrel_usage = Some(u);
        }
    }

    fn push_sample(&mut self, sample: &HostSample) {
        self.snapshot.cpu_percent = Some(sample.cpu_percent());
        self.snapshot.ram_used_bytes = Some(sample.memory_used_bytes());
        self.snapshot.ram_total_bytes = Some(sample.memory_total_bytes());
        self.snapshot.gpu_percent = sample.gpu_percent();
        if let Some(g) = sample.gpus().first() {
            self.snapshot.gpu_vram_used = g.memory_used_bytes;
            self.snapshot.gpu_vram_total = g.memory_total_bytes;
            self.snapshot.gpu_name = Some(g.name.clone());
        }
        self.snapshot.net_rx_bps = sample
            .network()
            .map(|n| n.rx_bytes_per_sec().max(0.0) as u64);
        self.snapshot.net_tx_bps = sample
            .network()
            .map(|n| n.tx_bytes_per_sec().max(0.0) as u64);

        push_bounded(&mut self.snapshot.cpu_history, sample.cpu_percent());
        let ram_pct = if sample.memory_total_bytes() > 0 {
            (sample.memory_used_bytes() as f32 / sample.memory_total_bytes() as f32) * 100.0
        } else {
            0.0
        };
        push_bounded(&mut self.snapshot.ram_history, ram_pct);
        if let Some(gpu) = sample.gpu_percent() {
            push_bounded(&mut self.snapshot.gpu_history, gpu);
        }
        if let Some(net) = sample.network() {
            let total_kbs = (net.rx_bytes_per_sec() + net.tx_bytes_per_sec()) as f32 / 1024.0;
            push_bounded(&mut self.snapshot.net_history, total_kbs);
        }
    }

    /// Titlebar metrics capsule matching `main`'s `host_metrics::titlebar_capsule`:
    /// upper readings row + 12px micro-sparklines (vertical bars for CPU/GPU,
    /// step line + area fill for RAM), hover tooltip, click opens Activity Monitor.
    pub(crate) fn render_titlebar_capsule(
        &self,
        window: &Window,
        cx: &App,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Option<(AnyElement, f32)> {
        let toolbar = cx.global::<Config>().toolbar;
        let show_cpu = toolbar.cpu;
        let show_ram = toolbar.ram;
        let show_gpu = toolbar.gpu && self.snapshot.gpu_percent.is_some();
        if !show_cpu && !show_ram && !show_gpu {
            return None;
        }
        let viewport_w = window.viewport_size().width.as_f32();
        let rem_size = window.rem_size().as_f32();
        let scale = rem_size / 16.;
        // Responsive TitlebarFit matching `main/src/ui/window_chrome.rs`:
        // hide entirely below 640px, drop micro-sparkline charts below 880px so
        // the titlebar drag grip (>= 40px) is never crushed.
        if viewport_w < 640.0 * scale {
            return None;
        }
        let show_charts = viewport_w >= 880.0 * scale;
        let mut cols = 0usize;
        let mut content_w = 2. * CAPSULE_PAD;
        if show_cpu {
            content_w += CPU_COL_W;
            cols += 1;
        }
        if show_ram {
            content_w += RAM_COL_W;
            cols += 1;
        }
        if show_gpu {
            content_w += GPU_COL_W;
            cols += 1;
        }
        content_w += COL_GAP * cols.saturating_sub(1) as f32;
        let capsule_w = content_w.ceil() * scale;
        let strip_w = capsule_w + METRICS_GROUP_GAP_REM * rem_size;

        let theme = cx.theme();
        let cpu_color = theme.accent;
        let ram_color = theme.success;
        let gpu_color = theme.warning;
        let capsule_bg = theme.muted.opacity(0.5);
        let detail = self.snapshot.detail_tooltip();

        let mut readings = h_flex()
            .id("titlebar-metric-readings")
            .w_full()
            .items_center()
            .gap(rems(COL_GAP / 16.));
        if show_cpu {
            let pct = self.snapshot.cpu_percent.unwrap_or(0.0);
            readings = readings.child(capsule_reading(
                "titlebar-metric-cpu",
                "CPU",
                format!("{:.0}%", pct.round()),
                CPU_COL_W * scale,
                cx,
            ));
        }
        if show_ram {
            let used = self.snapshot.ram_used_bytes.unwrap_or(0);
            readings = readings.child(capsule_reading(
                "titlebar-metric-ram",
                t(L10nKey::HostMetricsRam),
                format_bytes_gb(used),
                RAM_COL_W * scale,
                cx,
            ));
        }
        if show_gpu {
            let pct = self.snapshot.gpu_percent.unwrap_or(0.0);
            readings = readings.child(capsule_reading(
                "titlebar-metric-gpu",
                "GPU",
                format!("{:.0}%", pct.round()),
                GPU_COL_W * scale,
                cx,
            ));
        }

        let cpu_buckets = right_aligned_buckets(&self.snapshot.cpu_history, TITLEBAR_BUCKETS);
        let ram_buckets = right_aligned_buckets(&self.snapshot.ram_history, TITLEBAR_BUCKETS);
        let gpu_buckets = right_aligned_buckets(&self.snapshot.gpu_history, TITLEBAR_BUCKETS);

        let mut trends = h_flex()
            .id("titlebar-metric-trends")
            .w_full()
            .items_center()
            .gap(rems(COL_GAP / 16.));
        if show_cpu {
            trends = trends.child(trend_chart(
                "titlebar-metric-cpu-chart",
                cpu_buckets,
                false,
                cpu_color,
                100.,
                Some(CPU_COL_W * scale),
                12. * scale,
            ));
        }
        if show_ram {
            trends = trends.child(trend_chart(
                "titlebar-metric-ram-chart",
                ram_buckets,
                true,
                ram_color,
                100.,
                Some(RAM_COL_W * scale),
                12. * scale,
            ));
        }
        if show_gpu {
            trends = trends.child(trend_chart(
                "titlebar-metric-gpu-chart",
                gpu_buckets,
                false,
                gpu_color,
                100.,
                Some(GPU_COL_W * scale),
                12. * scale,
            ));
        }

        let tip = detail.clone();
        let capsule = v_flex()
            .id("titlebar-metrics")
            .flex_none()
            .w(px(capsule_w))
            .px(rems(CAPSULE_PAD / 16.))
            .py(rems(4. / 16.))
            .gap(rems(3. / 16.))
            .items_center()
            .justify_center()
            .rounded(px(9. * scale))
            .bg(capsule_bg)
            .hover(|s| s.bg(theme.muted.opacity(0.75)))
            .cursor_pointer()
            .occlude()
            .font_features(crate::ui::theme::tabular_figures())
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .on_click(move |_, window, cx| on_click(window, cx))
            .child(readings)
            .when(show_charts, |c| c.child(trends));

        Some((capsule.into_any_element(), strip_w))
    }
}

impl Render for HostMetricsSampler {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

fn push_bounded(buf: &mut VecDeque<f32>, val: f32) {
    if buf.len() >= MAX_SAMPLES {
        buf.pop_front();
    }
    buf.push_back(val);
}

/// Right-aligned bucket array of length `count` matching `main`'s rolling
/// sparkline window (older empty slots on the left stay `None`).
pub(crate) fn right_aligned_buckets(history: &VecDeque<f32>, count: usize) -> Vec<Option<f32>> {
    let mut out = vec![None; count];
    if history.is_empty() || count == 0 {
        return out;
    }
    let len = history.len();
    if len <= count {
        let offset = count - len;
        for (i, &v) in history.iter().enumerate() {
            out[offset + i] = Some(v);
        }
    } else {
        let start = len - count;
        for (i, &v) in history.iter().skip(start).enumerate() {
            out[i] = Some(v);
        }
    }
    out
}

/// Downsample the last `window_secs` samples into `count` right-aligned buckets
/// for Activity Monitor's 2m / 15m / 1h time ranges.
pub(crate) fn range_buckets(
    history: &VecDeque<f32>,
    window_secs: usize,
    count: usize,
) -> Vec<Option<f32>> {
    let mut out = vec![None; count];
    if history.is_empty() || count == 0 || window_secs == 0 {
        return out;
    }
    let take = history.len().min(window_secs);
    let slice_start = history.len() - take;
    let per_bucket = (window_secs as f32 / count as f32).max(1.0);
    for (idx, &v) in history.iter().skip(slice_start).enumerate() {
        let age_from_right = take - 1 - idx;
        let bucket_from_right = (age_from_right as f32 / per_bucket) as usize;
        if bucket_from_right < count {
            let slot = count - 1 - bucket_from_right;
            out[slot] = Some(match out[slot] {
                Some(prev) => (prev + v) * 0.5,
                None => v,
            });
        }
    }
    out
}

/// Exact `main` micro-sparkline canvas: vertical bars for utilization rates
/// (CPU/GPU), step line + 0.14 area fill for quantities (RAM/Network), plus a
/// 1px baseline at 0.16 opacity.
pub(crate) fn trend_chart(
    id: impl Into<ElementId>,
    buckets: Vec<Option<f32>>,
    line: bool,
    color: Hsla,
    scale: f32,
    width: Option<f32>,
    height: f32,
) -> AnyElement {
    let bucket_count = buckets.len().max(1);
    let scale = scale.max(1.0);
    div()
        .id(id)
        .map(|el| match width {
            Some(w) => el.w(px(w)).max_w_full().flex_none(),
            None => el.w_full(),
        })
        .h(px(height))
        .child(
            gpui_kit::canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let width_px = match width {
                        Some(w) => bounds.size.width.as_f32().min(w),
                        None => bounds.size.width.as_f32(),
                    };
                    let height_px = bounds.size.height.as_f32().min(height);
                    if width_px <= 0. || height_px <= 0. {
                        return;
                    }
                    window.paint_quad(fill(
                        gpui_kit::Bounds {
                            origin: gpui_kit::point(
                                bounds.origin.x,
                                bounds.origin.y + px(height_px - 1.),
                            ),
                            size: gpui_kit::size(px(width_px), px(1.)),
                        },
                        color.opacity(0.16),
                    ));
                    let slot = width_px / bucket_count as f32;
                    let x = |ix: usize| bounds.origin.x + px((ix as f32 + 0.5) * slot);
                    let y = |v: f32| {
                        bounds.origin.y + px(height_px - (v.clamp(0., scale) / scale) * height_px)
                    };
                    if line {
                        let stroke = 1.5_f32.min(slot * 0.45).max(1.);
                        let area_fill = color.opacity(0.14);
                        let mut prev: Option<(usize, f32)> = None;
                        for (ix, bucket) in buckets.iter().enumerate() {
                            let Some(v) = *bucket else {
                                prev = None;
                                continue;
                            };
                            if let Some((pix, pv)) = prev {
                                let (x0, x1) = (x(pix), x(ix));
                                let (y0, y1) = (y(pv), y(v));
                                let run = (x1 - x0).max(px(stroke));
                                let fill_h = (bounds.origin.y + px(height_px) - y0).max(px(0.));
                                if fill_h > px(0.) {
                                    window.paint_quad(fill(
                                        gpui_kit::Bounds {
                                            origin: gpui_kit::point(x0, y0),
                                            size: gpui_kit::size(run, fill_h),
                                        },
                                        area_fill,
                                    ));
                                }
                                window.paint_quad(fill(
                                    gpui_kit::Bounds {
                                        origin: gpui_kit::point(x0, y0 - px(stroke / 2.)),
                                        size: gpui_kit::size(run, px(stroke)),
                                    },
                                    color,
                                ));
                                let rise = y1 - y0;
                                if rise.abs() > px(stroke) {
                                    window.paint_quad(fill(
                                        gpui_kit::Bounds {
                                            origin: gpui_kit::point(
                                                x1 - px(stroke / 2.),
                                                y0.min(y1),
                                            ),
                                            size: gpui_kit::size(px(stroke), rise.abs()),
                                        },
                                        color,
                                    ));
                                }
                            }
                            prev = Some((ix, v));
                        }
                    } else {
                        let bar_w = (slot * 0.65).max(1.5);
                        for (ix, bucket) in buckets.iter().enumerate() {
                            let Some(v) = *bucket else { continue };
                            let bar_h = ((v.clamp(0., scale) / scale) * height_px).max(1.5);
                            window.paint_quad(fill(
                                gpui_kit::Bounds {
                                    origin: gpui_kit::point(
                                        bounds.origin.x
                                            + px(ix as f32 * slot + (slot - bar_w) / 2.),
                                        bounds.origin.y + px(height_px - bar_h),
                                    ),
                                    size: gpui_kit::size(px(bar_w), px(bar_h)),
                                },
                                color,
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn capsule_reading(
    id: &'static str,
    label: &'static str,
    value: String,
    width: f32,
    cx: &App,
) -> AnyElement {
    h_flex()
        .id(id)
        .w(px(width))
        .flex_none()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label),
        )
        .child(
            div()
                .min_w_0()
                .text_ellipsis()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(SharedString::from(value)),
        )
        .into_any_element()
}

pub(crate) fn format_bytes_gb(bytes: u64) -> String {
    let gb = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{gb:.1} GB")
}

pub(crate) fn format_rate(bps: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let b = bps as f64;
    if b >= MB {
        format!("{:.1} MB/s", b / MB)
    } else if b >= KB {
        format!("{:.0} KB/s", b / KB)
    } else {
        format!("{bps} B/s")
    }
}
