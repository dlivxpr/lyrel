//! Shared whole-host CPU/RAM/network sampling for the title bar and Activity
//! Monitor (#373, #375).
//!
//! Sampling is demand-driven, exactly like the daemon side: a weak per-host
//! view polls only while some consumer shows the host, and stops when every
//! window stopped showing it. The samples themselves live in a separate
//! run-scoped history keyed by `HostId`, so switching or closing a view can
//! neither destroy the current-run trend nor keep polling a host nobody
//! watches. The title-bar strip and the monitor's resource tiles read the
//! same history; unsampled stretches stay blank. The network series is
//! negotiated per peer (`host-network-metrics-v1`): an absent field means
//! unsupported on a peer without the name and a missing reading on one with
//! it — never a quiet zero.
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, tooltip::Tooltip, v_flex};
use gpui_kit::{
    Anchor, AnyElement, App, Context, Entity, Global, IntoElement, Render, WeakEntity, Window, div,
    fill, prelude::*, px, rems,
};
use lyrel_core::host::{
    Host as _, HostId,
    metrics::{GpuDeviceSample, HostMetrics, HostSample, MetricsState},
    remote::RemoteHost,
};

use crate::ui::app::LyrelApp;
use crate::ui::desktop_lookups::HostLinks;
use crate::ui::local_link::{LocalLink, LocalLinkStatus};
use crate::ui::remote_workspace::{MachineStatus, RemoteLinks};
use crate::ui::window_chrome::METRICS_GROUP_GAP_REM;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

/// How often the sampler asks its host for a reading while something shows it.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// The widest approved trend window (1 hour) sets how much history a run
/// keeps: older samples are dropped only once they can no longer appear.
const HISTORY_SPAN_MILLIS: u64 = 3_600_000;

/// Every approved window renders into the same number of display slots, so
/// long views aggregate samples per slot and keep the peak.
const BUCKET_COUNT: usize = 60;

/// Per-metric minimum column widths at the default 16px rem, measured with
/// the chrome's 12px (`text_xs`) system font: the identifying label, the 3px
/// gap and the widest reading the metric can show. CPU and GPU cap at
/// `100%`; RAM carries a unit and is sized for a three-digit gibibyte value
/// (`888.8 GB`) — a rarer four-digit reading still ellipsizes honestly
/// instead of widening every host's capsule.
const CPU_COLUMN_W: f32 = 54.;
const RAM_COLUMN_W: f32 = 78.;
const GPU_COLUMN_W: f32 = 55.;
/// The sparkline width the reviewed two-line capsule gave every metric:
/// (204 - 2*10 padding - 2*6 gaps) / 3 ≈ 57. A charts capsule never narrows
/// a column below it.
const CHART_COLUMN_MIN_W: f32 = 57.;
/// Gap between the capsule's columns, mirrored by the readings and trends
/// rows.
const CAPSULE_COLUMN_GAP: f32 = 6.;
/// Inner breathing room, mirrored by the capsule builder.
const CAPSULE_PAD: f32 = 10.;

/// One enabled metric's column width at the default scale: its reading
/// minimum, widened to the sparkline minimum when charts show.
fn capsule_column_w(reading_min: f32, charts: bool) -> f32 {
    if charts {
        reading_min.max(CHART_COLUMN_MIN_W)
    } else {
        reading_min
    }
}

/// The enabled metrics' column widths at the default scale, in paint order.
fn capsule_columns(cpu: bool, ram: bool, gpu: bool, charts: bool) -> impl Iterator<Item = f32> {
    [
        cpu.then_some(CPU_COLUMN_W),
        ram.then_some(RAM_COLUMN_W),
        gpu.then_some(GPU_COLUMN_W),
    ]
    .into_iter()
    .flatten()
    .map(move |reading_min| capsule_column_w(reading_min, charts))
}

/// The capsule's content width at the default 16px rem: padding, one column
/// per enabled metric and the gaps between them. The width is the sum of the
/// enabled columns — never a proportional share of the three-metric capsule —
/// so a lone RAM reading keeps its full `13.1 GB` instead of ellipsizing.
fn capsule_content_w(cpu: bool, ram: bool, gpu: bool, charts: bool) -> f32 {
    let mut columns = 0u8;
    let mut width = 2. * CAPSULE_PAD;
    for column in capsule_columns(cpu, ram, gpu, charts) {
        width += column;
        columns += 1;
    }
    width + CAPSULE_COLUMN_GAP * f32::from(columns.saturating_sub(1))
}

/// Strip width (capsule plus its trailing gap) for the enabled metrics at
/// `rem_size` — the number the chrome budget subtracts beside the centered
/// Park slot. Every enabled metric contributes its own minimum column, and
/// the whole strip is rem-scaled like the rest of the chrome.
pub(crate) fn capsule_strip_w(cpu: bool, ram: bool, gpu: bool, charts: bool, rem_size: f32) -> f32 {
    capsule_content_w(cpu, ram, gpu, charts).ceil() * (rem_size / 16.)
        + METRICS_GROUP_GAP_REM * rem_size
}

#[derive(Clone)]
pub(crate) enum MetricsSource {
    Local(Arc<lyrel_core::daemon::control::ControlClient>),
    Remote(Arc<RemoteHost>),
}

impl MetricsSource {
    pub(crate) fn get(host: HostId, cx: &mut App) -> Option<Self> {
        if host.is_local() {
            LocalLink::client(cx).map(Self::Local)
        } else {
            HostLinks::get(cx, host).map(Self::Remote)
        }
    }

    fn sample(&self) -> std::io::Result<HostMetrics> {
        match self {
            Self::Local(client) => client.host_metrics(),
            Self::Remote(host) => host.host_metrics(),
        }
    }

    pub(crate) fn disk_usage(
        &self,
        dir: &str,
    ) -> std::io::Result<lyrel_core::host::disk::DiskUsage> {
        match self {
            Self::Local(client) => client.disk_usage(dir),
            Self::Remote(host) => host.disk_usage(std::path::Path::new(dir)),
        }
    }

    pub(crate) fn host_procs(&self) -> std::io::Result<crate::daemon::protocol::HostProcs> {
        match self {
            Self::Local(client) => client.host_procs(),
            Self::Remote(host) => host.host_procs(),
        }
    }

    pub(crate) fn host_end_process(
        &self,
        target: crate::daemon::protocol::ProcIdentity,
    ) -> std::io::Result<crate::daemon::protocol::EndProcessOutcome> {
        match self {
            Self::Local(client) => client.host_end_process(target),
            Self::Remote(host) => host.host_end_process(target),
        }
    }

    pub(crate) fn supports_host_procs(&self) -> bool {
        match self {
            Self::Local(client) => client
                .hello()
                .has_feature(lyrel_core::daemon::control::feature::HOST_PROCS),
            Self::Remote(host) => host.has_host_procs(),
        }
    }

    pub(crate) fn same_connection(&self, current: &Self) -> bool {
        match (self, current) {
            (Self::Local(old), Self::Local(current)) => Arc::ptr_eq(old, current),
            (Self::Remote(old), Self::Remote(current)) => Arc::ptr_eq(old, current),
            _ => false,
        }
    }

    fn response_state(
        &self,
        host: HostId,
        result: std::io::Result<HostMetrics>,
        cx: &mut App,
    ) -> State {
        let Some(current) = Self::get(host, cx).filter(Self::is_connected) else {
            return missing_source(host, cx);
        };
        match result {
            // A replacement control connection to this same daemon does not
            // invalidate a successful whole-host sample. The daemon instance,
            // not the Arc allocation, owns the measurement.
            Ok(snapshot) if snapshot.instance() == current.instance() => State::Ready(snapshot),
            Ok(_) => State::Waiting,
            // An old connection's error says nothing about its replacement,
            // even when both connections speak to the same daemon instance.
            Err(_) if !self.same_connection(&current) => State::Waiting,
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => State::Unsupported,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotConnected
                        | std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::BrokenPipe
                        | std::io::ErrorKind::UnexpectedEof
                ) =>
            {
                missing_source(host, cx)
            }
            Err(error) => State::Failed(error.to_string()),
        }
    }

    pub(crate) fn instance(&self) -> &str {
        match self {
            Self::Local(client) => &client.hello().instance,
            Self::Remote(host) => &host.peer().instance,
        }
    }

    /// Whether the peer negotiated `host-network-metrics-v1`. An old or
    /// non-native peer never carries the network field, and the network tile
    /// must read that as unsupported rather than wait for it.
    fn supports_network(&self) -> bool {
        match self {
            Self::Local(client) => client
                .hello()
                .has_feature(lyrel_core::daemon::control::feature::HOST_NETWORK_METRICS),
            Self::Remote(host) => host
                .peer()
                .has_feature(lyrel_core::daemon::control::feature::HOST_NETWORK_METRICS),
        }
    }

    pub(crate) fn is_connected(&self) -> bool {
        match self {
            Self::Local(client) => client.is_connected(),
            Self::Remote(host) => host.client().is_connected(),
        }
    }
}

/// The demand side: one weak sampler view per host. While any consumer shows
/// the host, something holds the entity and its poll loop runs; when every
/// consumer lets go, the view drops and polling stops with it.
#[derive(Default)]
struct MetricsViews(HashMap<HostId, WeakEntity<HostMetricsView>>);
impl Global for MetricsViews {}

/// The retention side: run-scoped sample histories keyed by host, independent
/// of which view (if any) is alive. A view closing cannot destroy the trend.
#[derive(Default)]
struct MetricsHistories(HashMap<HostId, SampleHistory>);
impl Global for MetricsHistories {}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum State {
    Waiting,
    Connecting,
    Reconnecting,
    Ready(HostMetrics),
    Disconnected,
    Unsupported,
    Failed(String),
}

pub(crate) fn missing_source(host: HostId, cx: &App) -> State {
    if host.is_local() {
        return match LocalLink::status(cx) {
            LocalLinkStatus::Connecting => State::Connecting,
            LocalLinkStatus::Reconnecting => State::Reconnecting,
            // A supposedly connected source that is missing or just failed a
            // transport request must not pass its last sample off as current.
            LocalLinkStatus::Disconnected | LocalLinkStatus::Connected => State::Disconnected,
        };
    }
    match RemoteLinks::machine_status(cx, host) {
        Some(MachineStatus::Connecting) => State::Connecting,
        Some(MachineStatus::Reconnecting { .. }) => State::Reconnecting,
        _ => State::Disconnected,
    }
}

/// The approved trend windows. The selector and the charts speak this.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum MetricsRange {
    #[default]
    TwoMinutes,
    QuarterHour,
    Hour,
}

impl MetricsRange {
    pub(crate) fn all() -> [Self; 3] {
        [Self::TwoMinutes, Self::QuarterHour, Self::Hour]
    }

    fn seconds(self) -> u64 {
        match self {
            Self::TwoMinutes => 120,
            Self::QuarterHour => 900,
            Self::Hour => 3600,
        }
    }

    fn label_key(self) -> L10nKey {
        match self {
            Self::TwoMinutes => L10nKey::MonitorRangeTwoMinutes,
            Self::QuarterHour => L10nKey::MonitorRangeQuarterHour,
            Self::Hour => L10nKey::MonitorRangeHour,
        }
    }
}

/// One aggregated display slot: the peak of every sample that fell into it,
/// so long windows compress without flattening spikes. `None` is a slot no
/// sample reached — an unsampled stretch stays blank rather than reading as
/// a quiet zero. GPU and network can be absent within populated slots.
#[derive(Clone, Copy)]
pub(crate) struct TrendBucket {
    pub(crate) cpu: f32,
    pub(crate) memory: f32,
    pub(crate) gpu: Option<f32>,
    pub(crate) network_rx: f32,
    pub(crate) network_tx: f32,
}

/// One kept reading, stamped with the GUI-side arrival time. The wire's own
/// clock is the remote's and is never compared against the GUI wall clock —
/// gaps and retention are honest local elapsed time.
#[derive(Clone)]
struct StampedSample {
    arrived_millis: u64,
    sample: HostSample,
}

/// The run-scoped sample store. Only successful readings are kept; a stretch
/// without readings is a gap the charts leave blank. Readings carry the
/// daemon instance they came from: a peer instance change drops the old
/// samples rather than letting the new daemon present its predecessor's.
#[derive(Default)]
struct SampleHistory {
    instance: Option<String>,
    arrivals: VecDeque<StampedSample>,
}

impl SampleHistory {
    fn push(&mut self, sample: HostSample, instance: &str) {
        // A zero total would divide by zero downstream and is not a real
        // memory reading, so it never enters the history.
        if sample.memory_total_bytes() == 0 {
            return;
        }
        if self.instance.as_deref() != Some(instance) {
            self.arrivals.clear();
            self.instance = Some(instance.to_owned());
        }
        self.arrivals.push_back(StampedSample {
            arrived_millis: now_millis(),
            sample,
        });
        while let Some(front) = self.arrivals.front() {
            let span = self.arrivals.back().map_or(0, |back| {
                back.arrived_millis.saturating_sub(front.arrived_millis)
            });
            if span > HISTORY_SPAN_MILLIS {
                self.arrivals.pop_front();
            } else {
                break;
            }
        }
    }

    fn latest(&self) -> Option<&StampedSample> {
        self.arrivals.back()
    }

    /// Peak-per-slot aggregation over `range`, ending at `anchor_millis`
    /// (the newest arrival while healthy, or now during a disconnect, so the
    /// blank tail after the last reading stays visible).
    fn buckets(
        &self,
        range: MetricsRange,
        anchor_millis: u64,
        selected_gpu: Option<&str>,
    ) -> Vec<Option<TrendBucket>> {
        let span = range.seconds() * 1000;
        let start = anchor_millis.saturating_sub(span);
        let slot = (span / BUCKET_COUNT as u64).max(1);
        let mut out: Vec<Option<TrendBucket>> = vec![None; BUCKET_COUNT];
        for arrival in &self.arrivals {
            let at = arrival.arrived_millis;
            if at < start || at > anchor_millis {
                continue;
            }
            // The freshest reading lands exactly on the anchor; clamp it into
            // the last slot rather than dropping it past the window edge.
            let ix = (((at - start) / slot).min(BUCKET_COUNT as u64 - 1)) as usize;
            let sample = &arrival.sample;
            let cpu = sample.cpu_percent().clamp(0., 100.);
            let memory = (sample.memory_percent() as f32).clamp(0., 100.);
            let gpu = selected_gpu
                .and_then(|id| sample.gpu_device(id).map(|d| d.utilization_percent))
                .or_else(|| sample.gpu_percent())
                .map(|gpu| gpu.clamp(0., 100.));
            // A sample without a network reading leaves the slot's network
            // fields at negative infinity — a missing tick is a gap the
            // network chart skips, not a zero rate dragging on the peak.
            let (network_rx, network_tx) = sample
                .network()
                .map(|network| {
                    (
                        network.rx_bytes_per_sec() as f32,
                        network.tx_bytes_per_sec() as f32,
                    )
                })
                .unwrap_or((f32::NEG_INFINITY, f32::NEG_INFINITY));
            out[ix] = Some(match out[ix] {
                None => TrendBucket {
                    cpu,
                    memory,
                    gpu,
                    network_rx,
                    network_tx,
                },
                Some(prev) => TrendBucket {
                    cpu: prev.cpu.max(cpu),
                    memory: prev.memory.max(memory),
                    gpu: match (prev.gpu, gpu) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    },
                    network_rx: prev.network_rx.max(network_rx),
                    network_tx: prev.network_tx.max(network_tx),
                },
            });
        }
        out
    }
}

fn record_sample(host: HostId, sample: HostSample, instance: &str, cx: &mut App) {
    cx.default_global::<MetricsHistories>()
        .0
        .entry(host)
        .or_default()
        .push(sample, instance);
}

pub(crate) struct HostMetricsView {
    host: HostId,
    state: State,
}

impl HostMetricsView {
    /// The shared sampler for `host`, created on first demand and retained
    /// weakly: it lives only while some consumer shows the host. Title bar
    /// and monitor both enter here — one entity, one poll loop, one history
    /// per host.
    fn acquire(host: HostId, cx: &mut App) -> Entity<Self> {
        if let Some(view) = cx
            .default_global::<MetricsViews>()
            .0
            .get(&host)
            .and_then(WeakEntity::upgrade)
        {
            return view;
        }
        let view = cx.new(|cx| Self::new(host, cx));
        let views = &mut cx.default_global::<MetricsViews>().0;
        views.retain(|_, view| view.upgrade().is_some());
        views.insert(host, view.downgrade());
        view
    }

    fn new(host: HostId, cx: &mut Context<Self>) -> Self {
        cx.spawn(async move |this, cx| {
            loop {
                if this.upgrade().is_none() {
                    break;
                }
                let source = cx.update(|cx| MetricsSource::get(host, cx));
                let next = match source {
                    Some(source) => {
                        let query = source.clone();
                        let Some(result) =
                            lyrel_ui_base::host_ops::off_thread(move || query.sample()).await
                        else {
                            break;
                        };
                        cx.update(|cx| source.response_state(host, result, cx))
                    }
                    None => cx.update(|cx| missing_source(host, cx)),
                };
                if this
                    .update(cx, |view, cx| {
                        if let State::Ready(snapshot) = &next
                            && let MetricsState::Sample(sample) = snapshot.state()
                        {
                            record_sample(host, sample.clone(), snapshot.instance(), cx);
                        }
                        if view.state != next {
                            view.state = next;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
                cx.background_executor().timer(SAMPLE_INTERVAL).await;
            }
        })
        .detach();
        Self {
            host,
            state: if host.is_local() {
                if LocalLink::status(cx) == LocalLinkStatus::Connected {
                    State::Waiting
                } else {
                    missing_source(host, cx)
                }
            } else {
                State::Connecting
            },
        }
    }

    /// The render-time guard the status view always carried: a Ready sample
    /// is only trustworthy while its exact source is still connected for the
    /// same daemon instance. A lost or replaced route downgrades the reading
    /// before the next poll could, so a disconnect never displays stale
    /// numbers even for a frame.
    fn effective_state(&self, cx: &mut App) -> State {
        match &self.state {
            State::Ready(snapshot) => match MetricsSource::get(self.host, cx) {
                Some(source)
                    if source.is_connected() && source.instance() == snapshot.instance() =>
                {
                    self.state.clone()
                }
                Some(source) if source.is_connected() => State::Waiting,
                _ => missing_source(self.host, cx),
            },
            _ => self.state.clone(),
        }
    }

    /// Chart slots for `range`. Healthy samplers anchor at the newest
    /// arrival; a disconnected one anchors at now so the blank tail shows.
    fn trend(
        history: Option<&SampleHistory>,
        state: &State,
        range: MetricsRange,
        selected_gpu: Option<&str>,
    ) -> Vec<Option<TrendBucket>> {
        let anchor = match state {
            State::Ready(_) => history
                .and_then(SampleHistory::latest)
                .map_or_else(now_millis, |arrival| arrival.arrived_millis),
            _ => now_millis(),
        };
        history.map_or_else(
            || vec![None; BUCKET_COUNT],
            |h| h.buckets(range, anchor, selected_gpu),
        )
    }
}

impl Render for HostMetricsView {
    // The view is a shared poll owner, never mounted: its paint is nothing.
    // The title-bar strip and the monitor tiles render from its state and
    // the retained history instead.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// The freshest reading as presentation-ready text, plus the distinct state
/// word tiles show while there is nothing trustworthy to chart.
/// `network_supported` is the negotiated peer capability: it decides whether
/// an absent network field means an unsupported source ("—") or a sample
/// that will carry one shortly ("…").
fn readout(state: &State, network_supported: bool, selected_gpu: Option<&str>) -> MetricReadout {
    match state {
        State::Ready(snapshot) => match snapshot.state() {
            MetricsState::Sample(sample) => {
                let network = sample.network();
                let gpu_devices = sample.gpus().to_vec();
                let picked_gpu = selected_gpu
                    .and_then(|id| sample.gpu_device(id))
                    .or_else(|| {
                        sample.gpus().iter().max_by(|a, b| {
                            a.utilization_percent
                                .partial_cmp(&b.utilization_percent)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                    });
                let selected_gpu_id = selected_gpu
                    .and_then(|id| sample.gpu_device(id))
                    .map(|d| d.id.clone());
                let selected_gpu_name = selected_gpu
                    .and_then(|id| sample.gpu_device(id))
                    .map(|d| d.name.clone());
                let gpu = selected_gpu
                    .and_then(|id| sample.gpu_device(id).map(|d| d.utilization_percent))
                    .or_else(|| sample.gpu_percent());
                let gpu_memory_used_bytes = picked_gpu.and_then(|d| d.memory_used_bytes);
                let gpu_memory_total_bytes = picked_gpu.and_then(|d| d.memory_total_bytes);
                MetricReadout {
                    cpu: Some(sample.cpu_percent()),
                    memory_used_bytes: Some(sample.memory_used_bytes()),
                    memory_total_bytes: Some(sample.memory_total_bytes()),
                    gpu,
                    gpu_reason: sample.gpu_unavailable_reason().map(str::to_owned),
                    gpu_devices,
                    selected_gpu_id,
                    selected_gpu_name,
                    gpu_memory_used_bytes,
                    gpu_memory_total_bytes,
                    marker: None,
                    status: None,
                    detail: t_fmt(
                        L10nKey::HostMetricsSample,
                        &[
                            ("host", snapshot.hostname()),
                            ("used", &gb(sample.memory_used_bytes())),
                            ("total", &gb(sample.memory_total_bytes())),
                        ],
                    ),
                    network_supported,
                    network_rx_bytes_per_sec: network.map(|rate| rate.rx_bytes_per_sec()),
                    network_tx_bytes_per_sec: network.map(|rate| rate.tx_bytes_per_sec()),
                    // A missing network field on a supporting peer is the
                    // waiting family (fresh baseline, counter reset); on a
                    // peer without the capability it never arrives at all.
                    network_status: if network.is_some() {
                        None
                    } else if network_supported {
                        Some(t(L10nKey::HostMetricsWaiting))
                    } else {
                        Some(t(L10nKey::HostMetricsUnavailable))
                    },
                    network_detail: match network {
                        Some(rate) => t_fmt(
                            L10nKey::HostMetricsNetworkSample,
                            &[
                                ("host", snapshot.hostname()),
                                ("rx", &rate_text(rate.rx_bytes_per_sec())),
                                ("tx", &rate_text(rate.tx_bytes_per_sec())),
                            ],
                        ),
                        None if network_supported => t(L10nKey::HostMetricsWaiting).to_owned(),
                        None => t(L10nKey::HostMetricsUnavailable).to_owned(),
                    },
                }
            }
            MetricsState::Waiting => MetricReadout::pending(t(L10nKey::HostMetricsWaiting)),
            MetricsState::Unavailable(reason) => MetricReadout::down(
                t(L10nKey::HostMetricsUnavailable),
                t_fmt(L10nKey::HostMetricsFailed, &[("reason", reason)]),
            ),
        },
        State::Waiting => MetricReadout::pending(t(L10nKey::HostMetricsWaiting)),
        State::Connecting => MetricReadout::pending(t(L10nKey::HostMetricsConnecting)),
        State::Reconnecting => MetricReadout::pending(t(L10nKey::HostMetricsReconnecting)),
        State::Disconnected => MetricReadout::down(
            t(L10nKey::HostMetricsDisconnected),
            t(L10nKey::HostMetricsDisconnected).to_owned(),
        ),
        State::Unsupported => MetricReadout::down(
            t(L10nKey::HostMetricsUnavailable),
            t(L10nKey::HostMetricsUnavailable).to_owned(),
        ),
        State::Failed(reason) => MetricReadout::down(
            t(L10nKey::HostMetricsError),
            t_fmt(L10nKey::HostMetricsFailed, &[("reason", reason)]),
        ),
    }
}

struct MetricReadout {
    cpu: Option<f32>,
    memory_used_bytes: Option<u64>,
    memory_total_bytes: Option<u64>,
    /// The busiest-GPU-engine percentage; `None` while the sample carries
    /// no GPU reading (unavailable, or the peer predates GPU sampling).
    gpu: Option<f32>,
    /// The sampler's own reason for that miss, shown as the GPU slot's
    /// state word so the tile explains itself instead of bare `—`.
    gpu_reason: Option<String>,
    gpu_devices: Vec<GpuDeviceSample>,
    selected_gpu_id: Option<String>,
    selected_gpu_name: Option<String>,
    gpu_memory_used_bytes: Option<u64>,
    gpu_memory_total_bytes: Option<u64>,
    /// `Some(Pending)` is the "…" family (waiting/connecting), `Some(Down)`
    /// the "—" family (disconnected/unsupported/failed); `None` while a real
    /// sample is on screen.
    marker: Option<MetricMarker>,
    /// The short state word a tile shows beside its label. Shared by the
    /// whole readout; the GPU slot prefers [`Self::gpu_reason`].
    status: Option<gpui_kit::SharedString>,
    /// The hover detail: host, used and total memory.
    detail: String,
    /// Whether the peer negotiated `host-network-metrics-v1`.
    network_supported: bool,
    /// Off-host receive/transmit rates of the freshest sample; both or
    /// neither. `None` is a missing reading, never a quiet interface.
    network_rx_bytes_per_sec: Option<f64>,
    network_tx_bytes_per_sec: Option<f64>,
    /// The state word the network tile shows beside its label: absent while
    /// a real reading is on screen.
    network_status: Option<&'static str>,
    /// The network tile's hover detail: host, receive and transmit rates.
    network_detail: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MetricMarker {
    Pending,
    Down,
}

impl MetricReadout {
    fn pending(status: &'static str) -> Self {
        Self {
            cpu: None,
            memory_used_bytes: None,
            memory_total_bytes: None,
            gpu: None,
            gpu_reason: None,
            gpu_devices: Vec::new(),
            selected_gpu_id: None,
            selected_gpu_name: None,
            gpu_memory_used_bytes: None,
            gpu_memory_total_bytes: None,
            marker: Some(MetricMarker::Pending),
            status: Some(status.into()),
            detail: status.to_owned(),
            network_supported: false,
            network_rx_bytes_per_sec: None,
            network_tx_bytes_per_sec: None,
            network_status: Some(status),
            network_detail: status.to_owned(),
        }
    }

    fn down(status: &'static str, detail: String) -> Self {
        Self {
            cpu: None,
            memory_used_bytes: None,
            memory_total_bytes: None,
            gpu: None,
            gpu_reason: None,
            gpu_devices: Vec::new(),
            selected_gpu_id: None,
            selected_gpu_name: None,
            gpu_memory_used_bytes: None,
            gpu_memory_total_bytes: None,
            marker: Some(MetricMarker::Down),
            status: Some(status.into()),
            detail,
            network_supported: false,
            network_rx_bytes_per_sec: None,
            network_tx_bytes_per_sec: None,
            network_status: Some(status),
            network_detail: status.to_owned(),
        }
    }

    fn ready(&self) -> bool {
        self.cpu.is_some()
    }

    fn network_ready(&self) -> bool {
        self.network_rx_bytes_per_sec.is_some() && self.network_tx_bytes_per_sec.is_some()
    }

    fn marker_text(&self) -> &'static str {
        match self.marker {
            Some(MetricMarker::Pending) => "…",
            _ => "—",
        }
    }

    fn cpu_text(&self) -> String {
        match self.cpu {
            Some(cpu) => format!("{:.0}%", cpu),
            None => self.marker_text().into(),
        }
    }

    /// The title bar's RAM reading carries its unit beside CPU's and GPU's
    /// percentages: `13.1 GB`.
    fn memory_text(&self) -> String {
        match self.memory_used_bytes {
            Some(used) => format!("{} GB", gb(used)),
            None => self.marker_text().into(),
        }
    }

    fn memory_total_text(&self) -> Option<String> {
        self.memory_total_bytes
            .map(|total| format!("/ {} GB", gb(total)))
    }

    fn gpu_text(&self) -> String {
        match self.gpu {
            Some(gpu) => format!("{:.0}%", gpu),
            None => self.marker_text().into(),
        }
    }

    fn gpu_memory_text(&self) -> Option<String> {
        let used = self.gpu_memory_used_bytes?;
        match self.gpu_memory_total_bytes {
            Some(total) if total > 0 => Some(format!("{} / {} GB", gb(used), gb(total))),
            _ => Some(format!("{} GB", gb(used))),
        }
    }

    fn gpu_memory_ratio(&self) -> Option<f32> {
        let used = self.gpu_memory_used_bytes?;
        let total = self.gpu_memory_total_bytes.filter(|&t| t > 0)?;
        Some((used as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    /// The state word the GPU slot shows beside its label: the sampler's
    /// reason while a sample is on screen without a GPU reading, otherwise
    /// the shared pending/down word.
    fn gpu_status(&self) -> Option<gpui_kit::SharedString> {
        if self.gpu.is_some() {
            return None;
        }
        self.gpu_reason
            .as_deref()
            .map(Into::into)
            .or_else(|| self.status.clone())
    }

    /// The state word a monitor tile shows beside its label for `series`:
    /// the GPU slot prefers its unavailable reason over the shared word.
    fn status_for(&self, series: TrendSeries) -> Option<gpui_kit::SharedString> {
        match series {
            TrendSeries::Gpu => self.gpu_status(),
            _ => self.status.clone(),
        }
    }
    /// `↓ 2.1 MB/s`, or the marker family while nothing trustworthy is on
    /// screen: "…" while waiting on a supporting peer, "—" where the peer
    /// will never carry one (or the whole sampler is down).
    fn network_rx_text(&self) -> String {
        self.network_text(self.network_rx_bytes_per_sec, "↓")
    }

    /// The transmit half of [`Self::network_rx_text`], drawn dashed in the chart.
    fn network_tx_text(&self) -> String {
        self.network_text(self.network_tx_bytes_per_sec, "↑")
    }

    fn network_text(&self, rate: Option<f64>, arrow: &str) -> String {
        if let Some(rate) = rate {
            return format!("{arrow} {}", rate_text(rate));
        }
        // Without a rate the marker family speaks: the whole-sampler states
        // carry their own marker; a ready sample either waits on a
        // supporting peer ("…") or will never carry a reading ("—").
        match (self.marker, self.network_supported) {
            (Some(MetricMarker::Down), _) => format!("{arrow} —"),
            (Some(MetricMarker::Pending), _) => format!("{arrow} …"),
            (None, true) => format!("{arrow} …"),
            (None, false) => format!("{arrow} —"),
        }
    }
}

/// Bytes per second in the SI units link rates use (1 KB/s = 1000 B/s), one
/// decimal trimmed the way [`gb`] trims it: `512 B/s`, `240 KB/s`, `2.1 MB/s`.
pub(super) fn rate_text(bytes_per_sec: f64) -> String {
    const UNITS: [&str; 4] = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut value = bytes_per_sec.max(0.);
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1000.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[0])
    } else {
        format!(
            "{} {}",
            format!("{value:.1}").trim_end_matches(".0"),
            UNITS[unit]
        )
    }
}

fn gb(bytes: u64) -> String {
    let gib = bytes as f64 / 1_073_741_824.0;
    let text = format!("{gib:.1}");
    text.trim_end_matches(".0").to_owned()
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as u64)
}

/// Which series a chart draws. Later resource tickets add their fields to
/// [`TrendBucket`] and their series here; the network tile instead paints its
/// two series together in [`network_trend_chart`], so it needs no variant.
#[derive(Clone, Copy)]
enum TrendSeries {
    Cpu,
    Memory,
    Gpu,
}

impl TrendSeries {
    /// The series value out of a reached slot; `None` (GPU only, for now)
    /// paints a gap in that slot instead of a bar or step.
    fn get(self) -> fn(&TrendBucket) -> Option<f32> {
        match self {
            Self::Cpu => |bucket: &TrendBucket| Some(bucket.cpu),
            Self::Memory => |bucket: &TrendBucket| Some(bucket.memory),
            Self::Gpu => |bucket: &TrendBucket| bucket.gpu,
        }
    }

    /// Bars for utilization rates, a step line for quantities.
    fn line(self) -> bool {
        match self {
            Self::Cpu => false,
            Self::Memory => true,
            Self::Gpu => false,
        }
    }
}

/// A sparkline drawn straight into a canvas: one quad per bar or step
/// segment, nothing for a blank slot, so gaps read as gaps. `scale` is the
/// value that maps to the full height — 100 for utilization percentages, the
/// window peak for throughput series.
fn trend_chart(
    id: impl Into<gpui_kit::ElementId>,
    buckets: Vec<Option<TrendBucket>>,
    series: TrendSeries,
    color: gpui_kit::Hsla,
    scale: f32,
    width: Option<f32>,
    height: f32,
) -> AnyElement {
    let value = series.get();
    let line = series.line();
    div()
        .id(id)
        .test_support()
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
                    // Subtle baseline so low-utilization series still anchor cleanly.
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
                    let slot = width_px / BUCKET_COUNT as f32;
                    let x = |ix: usize| bounds.origin.x + px((ix as f32 + 0.5) * slot);
                    let y = |v: f32| {
                        bounds.origin.y + px(height_px - (v.clamp(0., scale) / scale) * height_px)
                    };
                    if line {
                        let stroke = 1.5_f32.min(slot * 0.45).max(1.);
                        let area_fill = color.opacity(0.14);
                        let mut prev: Option<(usize, f32)> = None;
                        for (ix, bucket) in buckets.iter().enumerate() {
                            // A blank slot, or a slot whose samples carry no
                            // value for this series, breaks the run — a gap
                            // stays a gap either way.
                            let Some(bucket) = bucket else {
                                prev = None;
                                continue;
                            };
                            let Some(v) = value(bucket) else {
                                prev = None;
                                continue;
                            };
                            let point = (ix, v);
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
                            prev = Some(point);
                        }
                    } else {
                        let bar_w = (slot * 0.65).max(1.5);
                        for (ix, bucket) in buckets.iter().enumerate() {
                            let Some(bucket) = bucket else { continue };
                            let Some(v) = value(bucket) else { continue };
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

/// One metric's reading in the capsule's upper line: identifying label and
/// current value. The wrapper keeps the old tile's element id and its host
/// detail as the accessible name, so pending and failed samplers still speak
/// their state word through the same seam. The column is the metric's own
/// measured width, so a wide RAM value never borrows from its neighbours;
/// the value's ellipsis remains only as the honest fallback for readings
/// beyond the measured minimum.
fn capsule_reading(
    id: &'static str,
    label: &'static str,
    detail: &str,
    value: String,
    width: f32,
    cx: &App,
) -> AnyElement {
    h_flex()
        .id(id)
        .aria_label(gpui_kit::SharedString::from(detail))
        .test_support()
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
                .id(format!("{id}-value"))
                .aria_label(gpui_kit::SharedString::from(value.clone()))
                .test_support()
                .min_w_0()
                .text_ellipsis()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(gpui_kit::SharedString::from(value)),
        )
        .into_any_element()
}

/// The title-bar capsule: one pill combining every enabled metric. Labels
/// and readings share the upper line; a short trend per metric sits below
/// when `charts` and a trustworthy sample allow, microchart ink against the
/// capsule's quiet fill. The hover carries the full host detail and the
/// click opens the Activity Monitor on the same samples. Everything scales
/// with the interface rem like the rest of the chrome.
#[allow(clippy::too_many_arguments)]
fn titlebar_capsule(
    readout: &MetricReadout,
    buckets: Vec<Option<TrendBucket>>,
    cpu: bool,
    ram: bool,
    gpu: bool,
    charts: bool,
    rem_size: f32,
    cx: &mut Context<LyrelApp>,
) -> AnyElement {
    let scale = rem_size / 16.;
    let width = capsule_strip_w(cpu, ram, gpu, charts, rem_size) - METRICS_GROUP_GAP_REM * rem_size;
    // Every metric paints in its own measured column — the same widths the
    // chrome budget summed — so the readings row and the trends row agree
    // and no reading is squeezed by its neighbours.
    let column = |reading_min: f32| capsule_column_w(reading_min, charts) * scale;
    let detail = readout.detail.clone();
    let cpu_color = cx.theme().accent;
    let memory_color = cx.theme().success;
    let gpu_color = cx.theme().warning;
    let capsule_bg = cx.theme().muted.opacity(0.5);

    let mut readings = h_flex()
        .id("titlebar-metric-readings")
        .test_support()
        .w_full()
        .items_center()
        .gap(rems(6. / 16.));
    if cpu {
        readings = readings.child(capsule_reading(
            "titlebar-metric-cpu",
            "CPU",
            &detail,
            readout.cpu_text(),
            column(CPU_COLUMN_W),
            cx,
        ));
    }
    if ram {
        readings = readings.child(capsule_reading(
            "titlebar-metric-ram",
            t(L10nKey::HostMetricsRam),
            &detail,
            readout.memory_text(),
            column(RAM_COLUMN_W),
            cx,
        ));
    }
    if gpu {
        readings = readings.child(capsule_reading(
            "titlebar-metric-gpu",
            "GPU",
            &detail,
            readout.gpu_text(),
            column(GPU_COLUMN_W),
            cx,
        ));
    }

    let mut trends = h_flex()
        .id("titlebar-metric-trends")
        .test_support()
        .w_full()
        .items_center()
        .gap(rems(6. / 16.));
    if cpu {
        trends = trends.child(trend_chart(
            "titlebar-metric-cpu-chart",
            buckets.clone(),
            TrendSeries::Cpu,
            cpu_color,
            100.,
            Some(column(CPU_COLUMN_W)),
            12. * scale,
        ));
    }
    if ram {
        trends = trends.child(trend_chart(
            "titlebar-metric-ram-chart",
            buckets.clone(),
            TrendSeries::Memory,
            memory_color,
            100.,
            Some(column(RAM_COLUMN_W)),
            12. * scale,
        ));
    }
    if gpu {
        trends = trends.child(trend_chart(
            "titlebar-metric-gpu-chart",
            buckets,
            TrendSeries::Gpu,
            gpu_color,
            100.,
            Some(column(GPU_COLUMN_W)),
            12. * scale,
        ));
    }

    v_flex()
        .id("titlebar-metrics")
        .test_support()
        .flex_none()
        .w(px(width))
        .px(rems(CAPSULE_PAD / 16.))
        .py(rems(4. / 16.))
        .gap(rems(3. / 16.))
        .items_center()
        .justify_center()
        .rounded(px(9. * scale))
        .bg(capsule_bg)
        .cursor_pointer()
        .occlude()
        .aria_label(gpui_kit::SharedString::from(detail.clone()))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_activity_monitor(window, cx);
        }))
        .tooltip(move |window, cx| Tooltip::new(detail.clone()).build(window, cx))
        .child(readings)
        .when(charts && readout.ready(), |capsule| capsule.child(trends))
        .into_any_element()
}

/// Shared card chrome for Activity Monitor resource tiles.
pub(crate) fn monitor_card_style(theme: &gpui_kit::component::Theme) -> gpui_kit::Div {
    v_flex()
        .min_w_0()
        .p(px(10.))
        .gap(px(6.))
        .rounded(px(8.))
        .bg(theme.muted.opacity(0.42))
        .border_1()
        .border_color(theme.border.opacity(0.45))
}

/// One resource tile in the monitor (CPU / Memory): label + optional top-right
/// total or status, monospace primary reading, and a full-width trend chart.
fn monitor_tile(
    id: &'static str,
    label: &'static str,
    readout: &MetricReadout,
    buckets: Vec<Option<TrendBucket>>,
    series: TrendSeries,
    color: gpui_kit::Hsla,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let mono = theme.mono_font_family.clone();
    let (value, total) = match series {
        TrendSeries::Cpu => (readout.cpu_text(), None),
        TrendSeries::Memory => (readout.memory_text(), readout.memory_total_text()),
        TrendSeries::Gpu => (readout.gpu_text(), None),
    };
    let label_text = match &total {
        Some(total) => format!("{value} {total}"),
        None => value.clone(),
    };
    let status = readout.status_for(series);
    monitor_card_style(theme)
        .id(id)
        .aria_label(gpui_kit::SharedString::from(readout.detail.clone()))
        .test_support()
        .flex_1()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(11. / 16.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .when_some(status, |row, status| {
                    let tip = status.clone();
                    row.child(
                        div()
                            .id(format!("{id}-status"))
                            .min_w_0()
                            .flex_shrink(1.)
                            .text_ellipsis()
                            .text_size(rems(11. / 16.))
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .child(status),
                    )
                })
                .when_some(
                    total.filter(|_| readout.status_for(series).is_none()),
                    |row, total| {
                        row.child(
                            div()
                                .min_w_0()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .font_family(mono.clone())
                                .text_size(rems(11. / 16.))
                                .text_color(theme.muted_foreground)
                                .child(total),
                        )
                    },
                ),
        )
        .child(
            div()
                .id(format!("{id}-value"))
                .aria_label(gpui_kit::SharedString::from(label_text))
                .test_support()
                .whitespace_nowrap()
                .font_family(mono)
                .text_size(rems(1.))
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .child(value),
        )
        .when(readout.ready(), |tile| {
            tile.child(div().mt_auto().w_full().child(trend_chart(
                format!("{id}-chart"),
                buckets,
                series,
                color,
                100.,
                None,
                26.,
            )))
        })
        .into_any_element()
}

/// Full-width GPU tile: label + interactive per-host GPU selector on the top
/// row, utilization and VRAM reading in the middle, a 3px VRAM progress bar
/// when total VRAM is known, and a full-width utilization trend underneath.
#[allow(clippy::too_many_arguments)]
fn monitor_gpu_tile(
    readout: &MetricReadout,
    buckets: Vec<Option<TrendBucket>>,
    color: gpui_kit::Hsla,
    host_key: String,
    app: gpui_kit::WeakEntity<LyrelApp>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let mono = theme.mono_font_family.clone();
    let value = readout.gpu_text();
    let vram_text = readout.gpu_memory_text();
    let vram_ratio = readout.gpu_memory_ratio();
    let status = readout.gpu_status();
    let devices = readout.gpu_devices.clone();
    let selected_id = readout.selected_gpu_id.clone();

    let value_label = match &vram_text {
        Some(vram) => format!("{value} · {vram}"),
        None => value.clone(),
    };

    let picker_label: gpui_kit::SharedString = match &readout.selected_gpu_name {
        Some(name) => name.clone().into(),
        None if devices.len() == 1 => devices[0].name.clone().into(),
        None => t(L10nKey::MonitorGpuAutoShort).into(),
    };

    let selector = (!devices.is_empty()).then(|| {
        let devices_for_menu = devices.clone();
        let selected_for_menu = selected_id.clone();
        let host_key_for_menu = host_key.clone();
        let app_for_menu = app.clone();
        Button::new("monitor-gpu-selector")
            .ghost()
            .xsmall()
            .max_w(px(210.))
            .child(
                h_flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(rems(11. / 16.))
                            .text_color(theme.muted_foreground)
                            .child(picker_label.clone()),
                    )
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(px(10.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _window, _cx| {
                let is_auto = selected_for_menu.is_none();
                let app_auto = app_for_menu.clone();
                let key_auto = host_key_for_menu.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(L10nKey::MonitorGpuAuto))
                        .checked(is_auto)
                        .on_click(move |_, _, cx| {
                            if let Some(app) = app_auto.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.set_selected_gpu_for_host(key_auto.clone(), None, cx);
                                });
                            }
                        }),
                );
                for dev in &devices_for_menu {
                    let dev_id = dev.id.clone();
                    let checked = selected_for_menu.as_deref() == Some(dev_id.as_str());
                    let app_dev = app_for_menu.clone();
                    let key_dev = host_key_for_menu.clone();
                    let item_label = match (dev.memory_used_bytes, dev.memory_total_bytes) {
                        (Some(u), Some(tot)) if tot > 0 => {
                            format!(
                                "{}  ({:.0}% · {}/{} GB)",
                                dev.name,
                                dev.utilization_percent,
                                gb(u),
                                gb(tot)
                            )
                        }
                        _ => format!("{}  ({:.0}%)", dev.name, dev.utilization_percent),
                    };
                    menu = menu.item(PopupMenuItem::new(item_label).checked(checked).on_click(
                        move |_, _, cx| {
                            if let Some(app) = app_dev.upgrade() {
                                app.update(cx, |this, cx| {
                                    this.set_selected_gpu_for_host(
                                        key_dev.clone(),
                                        Some(dev_id.clone()),
                                        cx,
                                    );
                                });
                            }
                        },
                    ));
                }
                menu
            })
    });

    monitor_card_style(theme)
        .id("monitor-tile-gpu")
        .aria_label(gpui_kit::SharedString::from(readout.detail.clone()))
        .test_support()
        .w_full()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(11. / 16.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(t(L10nKey::MonitorColGpu)),
                )
                .when_some(selector, |row, selector| row.child(selector))
                .when_some(status.filter(|_| devices.is_empty()), |row, status| {
                    let tip = status.clone();
                    row.child(
                        div()
                            .id("monitor-tile-gpu-status")
                            .min_w_0()
                            .flex_shrink(1.)
                            .text_ellipsis()
                            .text_size(rems(11. / 16.))
                            .text_color(theme.muted_foreground)
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .child(status),
                    )
                }),
        )
        .child(
            h_flex()
                .id("monitor-tile-gpu-value")
                .aria_label(gpui_kit::SharedString::from(value_label))
                .test_support()
                .items_baseline()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .whitespace_nowrap()
                        .font_family(mono.clone())
                        .text_size(rems(1.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(value),
                )
                .when_some(vram_text, |row, vram| {
                    row.child(
                        h_flex()
                            .items_baseline()
                            .gap(px(4.))
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(rems(11. / 16.))
                                    .text_color(theme.muted_foreground)
                                    .child(t(L10nKey::MonitorGpuVram)),
                            )
                            .child(
                                div()
                                    .id("monitor-tile-gpu-vram")
                                    .test_support()
                                    .whitespace_nowrap()
                                    .font_family(mono.clone())
                                    .text_size(rems(11. / 16.))
                                    .text_color(theme.foreground)
                                    .child(vram),
                            ),
                    )
                }),
        )
        .when_some(vram_ratio, |tile, ratio| {
            tile.child(
                div()
                    .w_full()
                    .h(px(3.))
                    .rounded_full()
                    .bg(theme.border.opacity(0.45))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui_kit::relative(ratio))
                            .rounded_full()
                            .bg(color),
                    ),
            )
        })
        .when(readout.ready() && readout.gpu.is_some(), |tile| {
            tile.child(div().w_full().child(trend_chart(
                "monitor-tile-gpu-chart",
                buckets,
                TrendSeries::Gpu,
                color,
                100.,
                None,
                24.,
            )))
        })
        .into_any_element()
}

/// The network tile's two series in one canvas, per the approved figure:
/// receive as a solid step line and transmit as a dashed step line, both
/// scaled to the shared window peak so heights stay comparable. A blank slot
/// or a slot no network reading reached breaks both lines; a genuine zero
/// flattens them at the floor — idle and missing never look the same.
fn network_trend_chart(
    id: impl Into<gpui_kit::ElementId>,
    buckets: Vec<Option<TrendBucket>>,
    rx_color: gpui_kit::Hsla,
    tx_color: gpui_kit::Hsla,
    width: Option<f32>,
    height: f32,
) -> AnyElement {
    // A slot that never saw a network reading carries negative infinity; it
    // never wins the peak and the painters skip it, so unsampled time stays
    // blank rather than dragging the scale.
    let peak = buckets
        .iter()
        .flatten()
        .flat_map(|bucket| [bucket.network_rx, bucket.network_tx])
        .filter(|value| value.is_finite())
        .fold(0_f32, f32::max)
        .max(1.);
    div()
        .id(id)
        .test_support()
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
                        rx_color.opacity(0.14),
                    ));
                    let slot = width_px / BUCKET_COUNT as f32;
                    let x = |ix: usize| bounds.origin.x + px((ix as f32 + 0.5) * slot);
                    let y = |v: f32| {
                        bounds.origin.y + px(height_px - (v.clamp(0., peak) / peak) * height_px)
                    };
                    let stroke = 1.5_f32.min(slot * 0.45).max(1.);

                    // One shared geometry for both step series; the painter is
                    // what differs (solid vs dashed).
                    struct StepSeries {
                        color: gpui_kit::Hsla,
                        dashed: bool,
                    }
                    for series in [
                        StepSeries {
                            color: rx_color,
                            dashed: false,
                        },
                        StepSeries {
                            color: tx_color,
                            dashed: true,
                        },
                    ] {
                        let value = |bucket: &TrendBucket| {
                            if series.dashed {
                                bucket.network_tx
                            } else {
                                bucket.network_rx
                            }
                        };
                        let mut prev: Option<(usize, f32)> = None;
                        for (ix, bucket) in buckets.iter().enumerate() {
                            let Some(bucket) = bucket else {
                                prev = None;
                                continue;
                            };
                            let v = value(bucket);
                            if !v.is_finite() {
                                prev = None;
                                continue;
                            }
                            if let Some((pix, pv)) = prev {
                                let (x0, x1) = (x(pix), x(ix));
                                let (y0, y1) = (y(pv), y(v));
                                if series.dashed {
                                    paint_dashed_h(window, x0, x1, y0, stroke, series.color);
                                } else {
                                    let run = (x1 - x0).max(px(stroke));
                                    let fill_h = (bounds.origin.y + px(height_px) - y0).max(px(0.));
                                    if fill_h > px(0.) {
                                        window.paint_quad(fill(
                                            gpui_kit::Bounds {
                                                origin: gpui_kit::point(x0, y0),
                                                size: gpui_kit::size(run, fill_h),
                                            },
                                            series.color.opacity(0.12),
                                        ));
                                    }
                                    window.paint_quad(fill(
                                        gpui_kit::Bounds {
                                            origin: gpui_kit::point(x0, y0 - px(stroke / 2.)),
                                            size: gpui_kit::size(run, px(stroke)),
                                        },
                                        series.color,
                                    ));
                                }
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
                                        series.color,
                                    ));
                                }
                            }
                            prev = Some((ix, v));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Paint one horizontal run of the dashed transmit series: `DASH` on, `GAP`
/// off, measured along the run, clipping the tail. Runs shorter than a gap
/// vanish inside it exactly like a real dashed stroke; the vertical risers
/// stay solid so the step shape survives at small widths.
fn paint_dashed_h(
    window: &mut gpui_kit::Window,
    x0: gpui_kit::Pixels,
    x1: gpui_kit::Pixels,
    y: gpui_kit::Pixels,
    stroke: f32,
    color: gpui_kit::Hsla,
) {
    const DASH: f32 = 3.;
    const GAP: f32 = 2.;
    let mut cursor = x0;
    while cursor < x1 {
        let dash_end = cursor + px(DASH);
        let end = if dash_end < x1 { dash_end } else { x1 };
        window.paint_quad(fill(
            gpui_kit::Bounds {
                origin: gpui_kit::point(cursor, y - px(stroke / 2.)),
                size: gpui_kit::size(end - cursor, px(stroke)),
            },
            color,
        ));
        cursor = end + px(GAP);
    }
}

/// The Activity Monitor's network tile (#375): label, uniform-size monospace
/// receive/transmit rates with series-colored arrows, and a full-width
/// dual-series trend underneath.
fn monitor_network_tile(
    id: &'static str,
    label: &'static str,
    readout: &MetricReadout,
    buckets: Vec<Option<TrendBucket>>,
    rx_color: gpui_kit::Hsla,
    tx_color: gpui_kit::Hsla,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let mono = theme.mono_font_family.clone();
    let rx_text = readout.network_rx_text();
    let tx_text = readout.network_tx_text();
    let rx_rate = rx_text.strip_prefix("↓ ").unwrap_or(&rx_text).to_owned();
    let tx_rate = tx_text.strip_prefix("↑ ").unwrap_or(&tx_text).to_owned();

    monitor_card_style(theme)
        .id(id)
        .aria_label(gpui_kit::SharedString::from(readout.network_detail.clone()))
        .test_support()
        .flex_1()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .text_size(rems(11. / 16.))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .when_some(readout.network_status, |row, status| {
                    row.child(
                        div()
                            .min_w_0()
                            .text_ellipsis()
                            .text_size(rems(11. / 16.))
                            .text_color(theme.muted_foreground)
                            .child(status),
                    )
                }),
        )
        .child(
            v_flex()
                .gap(px(2.))
                .child(
                    h_flex()
                        .id(format!("{id}-rx"))
                        .aria_label(gpui_kit::SharedString::from(rx_text))
                        .test_support()
                        .items_center()
                        .gap(px(4.))
                        .font_family(mono.clone())
                        .text_size(rems(12. / 16.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(div().text_color(rx_color).child("↓"))
                        .child(div().whitespace_nowrap().child(rx_rate)),
                )
                .child(
                    h_flex()
                        .id(format!("{id}-tx"))
                        .aria_label(gpui_kit::SharedString::from(tx_text))
                        .test_support()
                        .items_center()
                        .gap(px(4.))
                        .font_family(mono)
                        .text_size(rems(12. / 16.))
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .child(div().text_color(tx_color).child("↑"))
                        .child(div().whitespace_nowrap().child(tx_rate)),
                ),
        )
        .when(readout.network_ready(), |tile| {
            tile.child(div().mt_auto().w_full().child(network_trend_chart(
                format!("{id}-chart"),
                buckets,
                rx_color,
                tx_color,
                None,
                24.,
            )))
        })
        .into_any_element()
}

impl LyrelApp {
    /// The host whose metrics this window shows: the context pane's host,
    /// falling back to the workspace host before any pane exists.
    pub(crate) fn metric_host(&self, window: &Window, cx: &App) -> HostId {
        self.context_pane(window, cx)
            .map_or_else(|| self.spawn_host(cx), |leaf| leaf.read(cx).host_id())
    }

    /// Which title-bar capsule this frame can afford, if any: `Some(true)`
    /// with microcharts, `Some(false)` readings only, `None` hidden. The
    /// same predicate drives demand (sampling) and paint, so a hidden
    /// capsule never keeps sampling and a shown one never disagrees about
    /// charts.
    fn titlebar_metrics_state(&self, window: &Window, cx: &Context<Self>) -> Option<bool> {
        let toolbar = cx.global::<Config>().toolbar;
        let count = u8::from(toolbar.cpu) + u8::from(toolbar.ram) + u8::from(toolbar.gpu);
        if count == 0 {
            return None;
        }
        if self.status_document_context(window, cx).is_some() {
            return None;
        }
        match self.titlebar_chrome_fit(window, cx) {
            crate::ui::window_chrome::TitlebarFit::Full => Some(true),
            crate::ui::window_chrome::TitlebarFit::NoCharts => Some(false),
            crate::ui::window_chrome::TitlebarFit::HiddenMetrics => None,
        }
    }

    /// The narrowing decision shared by metrics sampling and rendering.
    pub(crate) fn titlebar_chrome_fit(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> crate::ui::window_chrome::TitlebarFit {
        let toolbar = cx.global::<Config>().toolbar;
        let count = u8::from(toolbar.cpu) + u8::from(toolbar.ram) + u8::from(toolbar.gpu);
        let document = self.status_document_context(window, cx).is_some();
        let rem = window.rem_size().as_f32();
        let (full, compact) = if count == 0 || document {
            (0., 0.)
        } else {
            (
                capsule_strip_w(toolbar.cpu, toolbar.ram, toolbar.gpu, true, rem),
                capsule_strip_w(toolbar.cpu, toolbar.ram, toolbar.gpu, false, rem),
            )
        };
        crate::ui::window_chrome::titlebar_fit(
            window.viewport_size().width.as_f32(),
            rem,
            window.is_fullscreen(),
            crate::ui::window_chrome::titlebar_native_controls_width(window),
            !self.tabs.is_empty(),
            full,
            compact,
        )
    }

    /// Keep exactly one sampler alive for the host some consumer is showing,
    /// and release it when none is. The title bar counts while its strip is
    /// visible; the monitor counts while its tool is open on a live pane.
    /// Releasing the view stops its poll loop — the run-scoped history in
    /// `MetricsHistories` is what survives being offscreen.
    pub(crate) fn sync_host_metrics(&mut self, window: &Window, cx: &mut Context<Self>) {
        let host = self.metric_host(window, cx);
        let monitor_shown = self.right_panel_visible
            && matches!(
                self.right_panel_tab,
                lyrel_core::core::config::RightPanelTab::Monitor
            )
            && self.right_panel.procs_pane.is_some();
        let want = self.titlebar_metrics_state(window, cx).is_some() || monitor_shown;
        let current = self.metric_view.take();
        self.metric_view = match (want, current) {
            (true, Some(view)) if view.read(cx).host == host => Some(view),
            (true, _) => Some(HostMetricsView::acquire(host, cx)),
            (false, _) => None,
        };
    }

    pub(crate) fn open_activity_monitor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_right_panel_tab(lyrel_core::core::config::RightPanelTab::Monitor, window, cx);
    }

    /// Stable per-host key for persisting GPU preferences across restarts.
    pub(crate) fn metric_host_key(&self, host: HostId, window: &Window, cx: &App) -> String {
        if host.is_local() {
            return "local".into();
        }
        if let Some(pane) = self.context_pane(window, cx) {
            let view = pane.read(cx);
            if let Some(w) = view.workspace() {
                if let Some(remote) =
                    lyrel_ui_base::session::WorkspaceStore::remote_ref(cx, w.workspace)
                {
                    return crate::ui::desktop_lookups::route_label(cx, &remote);
                }
                if let Some(label) = w.label.as_deref() {
                    return label.to_owned();
                }
                return w.target.to_string();
            }
        }
        format!("remote-{}", host.0)
    }

    pub(crate) fn selected_gpu_for_host(&self, host_key: &str, cx: &App) -> Option<String> {
        cx.global::<Config>()
            .monitor_gpu_by_host
            .get(host_key)
            .cloned()
    }

    pub(crate) fn set_selected_gpu_for_host(
        &mut self,
        host_key: String,
        gpu_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let config = cx.global_mut::<Config>();
        match gpu_id {
            Some(id) => {
                config.monitor_gpu_by_host.insert(host_key, id);
            }
            None => {
                config.monitor_gpu_by_host.remove(&host_key);
            }
        }
        let _ = config.try_save();
        cx.notify();
    }

    /// The shared readout and trend for `host`, from the one live sampler
    /// and the retained history. The network series rides the same sample;
    /// its unsupported-vs-waiting distinction comes from the peer's
    /// negotiated capability, not from the sample itself.
    fn metric_presentation(
        &self,
        host: HostId,
        selected_gpu: Option<&str>,
        range: MetricsRange,
        cx: &mut App,
    ) -> (MetricReadout, Vec<Option<TrendBucket>>) {
        let state = match self
            .metric_view
            .as_ref()
            .filter(|view| view.read(cx).host == host)
        {
            Some(view) => view.update(cx, |view, cx| view.effective_state(cx)),
            None => missing_source(host, cx),
        };
        let network_supported = MetricsSource::get(host, cx).is_some_and(|s| s.supports_network());
        let history = cx.default_global::<MetricsHistories>().0.get(&host);
        (
            readout(&state, network_supported, selected_gpu),
            HostMetricsView::trend(history, &state, range, selected_gpu),
        )
    }

    /// The title-bar capsule, or `None` where it must not appear. Narrow
    /// windows drop the microcharts first and the whole capsule last; the
    /// readings themselves never shrink the native controls, the centered
    /// Park entry or the drag area — `window_chrome::titlebar_fit` already
    /// accounted for all of those.
    pub(crate) fn render_titlebar_metrics(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        fit: crate::ui::window_chrome::TitlebarFit,
    ) -> Option<(AnyElement, f32)> {
        let toolbar = cx.global::<Config>().toolbar;
        let count = u8::from(toolbar.cpu) + u8::from(toolbar.ram) + u8::from(toolbar.gpu);
        if count == 0
            || self.status_document_context(window, cx).is_some()
            || matches!(fit, crate::ui::window_chrome::TitlebarFit::HiddenMetrics)
        {
            return None;
        }
        let charts = fit.capsule_charts();
        let host = self.metric_host(window, cx);
        let host_key = self.metric_host_key(host, window, cx);
        let selected_gpu = self.selected_gpu_for_host(&host_key, cx);
        let (readout, buckets) =
            self.metric_presentation(host, selected_gpu.as_deref(), MetricsRange::TwoMinutes, cx);
        let rem = window.rem_size().as_f32();
        let strip = titlebar_capsule(
            &readout,
            buckets,
            toolbar.cpu,
            toolbar.ram,
            toolbar.gpu,
            charts,
            rem,
            cx,
        );
        Some((
            strip,
            capsule_strip_w(toolbar.cpu, toolbar.ram, toolbar.gpu, charts, rem),
        ))
    }

    /// The Activity Monitor's resource section: compact header merging host
    /// label and range selector, followed by the 2 + 1 (GPU) + 2 card grid
    /// and the expandable Lyrel usage bar.
    pub(crate) fn render_monitor_resources(
        &mut self,
        host_label: String,
        host_remote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let host = self.metric_host(window, cx);
        let host_key = self.metric_host_key(host, window, cx);
        let selected_gpu = self.selected_gpu_for_host(&host_key, cx);
        let range = self.monitor.range;
        let (readout, buckets) = self.metric_presentation(host, selected_gpu.as_deref(), range, cx);
        let theme = cx.theme();
        let cpu_color = theme.accent;
        let memory_color = theme.success;
        let gpu_color = theme.warning;
        let muted = theme.muted_foreground;
        let border = theme.border.opacity(0.45);
        let app = cx.entity().downgrade();

        let selector = h_flex()
            .id("monitor-range-selector")
            .test_support()
            .flex_none()
            .items_center()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(theme.muted.opacity(0.35))
            .children(MetricsRange::all().into_iter().map(|option| {
                let selected = option == range;
                let label = t(option.label_key());
                div()
                    .id(format!("monitor-range-{}", option.seconds()))
                    .aria_label(gpui_kit::SharedString::from(label))
                    .test_support()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(rems(11. / 16.))
                    .when(selected, |button| {
                        button
                            .bg(theme.background)
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                    })
                    .text_color(match selected {
                        true => theme.foreground,
                        false => muted,
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.monitor.range = option;
                        cx.notify();
                    }))
                    .child(label)
            }))
            .into_any_element();

        let top_bar = h_flex()
            .id("monitor-resources-heading")
            .test_support()
            .px(px(crate::ui::right_panel::TEXT_INSET))
            .pb(px(8.))
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                h_flex()
                    .id("monitor-host-line")
                    .aria_label(gpui_kit::SharedString::from(host_label.clone()))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .text_size(rems(12. / 16.))
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(
                        Icon::empty()
                            .path(match host_remote {
                                true => "icons/machine-remote.svg",
                                false => "icons/machine-local.svg",
                            })
                            .size(px(13.))
                            .text_color(muted),
                    )
                    .child(div().min_w_0().truncate().child(host_label)),
            )
            .child(selector)
            .into_any_element();

        let primary_tiles = h_flex()
            .id("monitor-resource-tiles")
            .test_support()
            .px(px(crate::ui::window_chrome::CONTENT_INSET))
            .gap(px(8.))
            .items_stretch()
            .child(monitor_tile(
                "monitor-tile-cpu",
                t(L10nKey::MonitorColCpu),
                &readout,
                buckets.clone(),
                TrendSeries::Cpu,
                cpu_color,
                cx,
            ))
            .child(monitor_tile(
                "monitor-tile-ram",
                t(L10nKey::MonitorColMemory),
                &readout,
                buckets.clone(),
                TrendSeries::Memory,
                memory_color,
                cx,
            ))
            .into_any_element();

        let gpu_tile = div()
            .id("monitor-resource-tile-gpu-row")
            .px(px(crate::ui::window_chrome::CONTENT_INSET))
            .child(monitor_gpu_tile(
                &readout,
                buckets.clone(),
                gpu_color,
                host_key,
                app,
                cx,
            ))
            .into_any_element();

        let secondary_tiles = h_flex()
            .id("monitor-resource-tiles-secondary")
            .test_support()
            .px(px(crate::ui::window_chrome::CONTENT_INSET))
            .gap(px(8.))
            .items_stretch()
            .child(monitor_network_tile(
                "monitor-tile-network",
                t(L10nKey::MonitorColNetwork),
                &readout,
                buckets,
                theme.accent,
                theme.warning,
                cx,
            ))
            .child(self.render_disk_tile(window, cx))
            .into_any_element();

        v_flex()
            .id("monitor-resources")
            .test_support()
            .flex_none()
            .gap(px(8.))
            .child(
                v_flex().child(top_bar).child(
                    div()
                        .mx(px(crate::ui::window_chrome::CONTENT_INSET))
                        .h(px(1.))
                        .bg(border),
                ),
            )
            .child(primary_tiles)
            .child(gpu_tile)
            .child(secondary_tiles)
            .child(self.render_lyrel_usage(window, cx))
            .into_any_element()
    }
}

#[cfg(test)]
#[path = "host_metrics_tests.rs"]
pub(crate) mod tests;
