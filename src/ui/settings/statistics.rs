//! 设置页「statistics」分组。

use super::*;
use gpui_kit::assets::IconName;
use gpui_kit::component::Selectable as _;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::{AnyElement, PathBuilder, canvas, point, relative};
use lyrel_insights::statistics::analysis::{Analysis, Breakdown, Day, Metric};
use lyrel_insights::statistics::pricing::{CATALOG_URL, Pricing, UnitPrice};
use lyrel_insights::statistics::sources::{SourceBinding, SourceBindings};
use lyrel_insights::statistics::{DateWindow, Period, Snapshot, StatisticsCache, Totals};
use lyrel_ui_base::host_registry::{HostId, HostRegistry};
use lyrel_ui_base::i18n::t_fmt;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum GroupKind {
    #[default]
    Models,
    Projects,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManagementSurface {
    Sources,
    Prices,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
#[serde(default)]
struct StoredStatisticsFile {
    pricing: Pricing,
    sources: SourceBindings,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    content_scroll: gpui_kit::ScrollHandle,
    calendar_scroll: gpui_kit::ScrollHandle,
    selected_host: HostId,
    snapshots: HashMap<HostId, Snapshot>,
    resolved_bindings: HashMap<HostId, Vec<SourceBinding>>,
    loading_host: Option<HostId>,
    scan_revision: u64,
    scan_error: Option<String>,
    group: GroupKind,
    common_page: usize,
    agent_page: usize,
    expanded_breakdown: Option<String>,
    custom_start_input: Option<Entity<InputState>>,
    custom_end_input: Option<Entity<InputState>>,
    custom_range: Option<(chrono::NaiveDate, chrono::NaiveDate)>,
    date_error: Option<String>,
    management_open: Option<ManagementSurface>,
    pricing: Pricing,
    sources: SourceBindings,
    settings_loaded: bool,
    source_editing: bool,
    source_agent: &'static str,
    source_input: Option<Entity<InputState>>,
    source_busy: bool,
    source_error: Option<String>,
    source_status: Option<String>,
    catalog_busy: bool,
    price_editing: bool,
    price_inputs: Vec<Entity<InputState>>,
    price_error: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            content_scroll: gpui_kit::ScrollHandle::new(),
            calendar_scroll: gpui_kit::ScrollHandle::new(),
            selected_host: HostId::LOCAL,
            snapshots: HashMap::new(),
            resolved_bindings: HashMap::new(),
            loading_host: None,
            scan_revision: 0,
            scan_error: None,
            group: GroupKind::Models,
            common_page: 0,
            agent_page: 0,
            expanded_breakdown: None,
            custom_start_input: None,
            custom_end_input: None,
            custom_range: None,
            date_error: None,
            management_open: None,
            pricing: Pricing::default(),
            sources: SourceBindings::default(),
            settings_loaded: false,
            source_editing: false,
            source_agent: "omp",
            source_input: None,
            source_busy: false,
            source_error: None,
            source_status: None,
            catalog_busy: false,
            price_editing: false,
            price_inputs: Vec::new(),
            price_error: None,
        }
    }
}

fn chart_transition(cx: &App) -> gpui_kit::base::Transition {
    gpui_kit::base::Transition::new(crate::ui::motion::duration_ms(200, cx))
        .ease(gpui_kit::ease_out_quint())
}

fn group_thousands(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, ch) in digits.chars().rev().enumerate() {
        if ix > 0 && ix % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn number(value: Option<u64>) -> String {
    value
        .map(group_thousands)
        .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into())
}

fn compact(value: Option<u64>) -> String {
    match value {
        Some(v) if v >= 1_000_000_000 => format!("{:.2}B", v as f64 / 1_000_000_000.),
        Some(v) if v >= 1_000_000 => format!("{:.1}M", v as f64 / 1_000_000.),
        Some(v) if v >= 1_000 => format!("{:.1}K", v as f64 / 1_000.),
        Some(value) => number(Some(value)),
        None => "—".into(),
    }
}

fn session_count(totals: &Totals) -> String {
    number(
        (totals.main_sessions() > 0 || totals.calls() > 0 || totals.is_complete())
            .then_some(totals.main_sessions()),
    )
}

fn money(value: Option<f64>) -> String {
    value
        .map(|v| format!("USD {v:.4}"))
        .unwrap_or_else(|| t(L10nKey::StatisticsUnpriced).into())
}

fn period_key(period: Period) -> L10nKey {
    match period {
        Period::Today => L10nKey::StatisticsToday,
        Period::LastSevenDays => L10nKey::StatisticsLastSevenDays,
        Period::Week => L10nKey::StatisticsWeek,
        Period::Month => L10nKey::StatisticsMonth,
        Period::Year => L10nKey::StatisticsYear,
        Period::All => L10nKey::StatisticsAll,
        Period::Custom => L10nKey::StatisticsCustom,
    }
}

fn metric_key(metric: Metric) -> L10nKey {
    match metric {
        Metric::Tokens => L10nKey::StatisticsTokens,
        Metric::Cost => L10nKey::StatisticsPricedCost,
        Metric::Sessions => L10nKey::StatisticsSessions,
    }
}

fn group_key(group: GroupKind) -> L10nKey {
    match group {
        GroupKind::Models => L10nKey::StatisticsModels,
        GroupKind::Projects => L10nKey::StatisticsProjects,
    }
}

fn agent_label(agent: &str) -> &str {
    match agent {
        "kimi" => "Kimi Code",
        "opencode" => "OpenCode",
        "hermes" => "Hermes",
        other => other,
    }
}

fn agent_opacity(agent: &str) -> f32 {
    match agent {
        "omp" => 1.,
        "pi" => 0.8,
        "opencode" => 0.65,
        "hermes" => 0.5,
        _ => 0.35,
    }
}

fn recorded_value(totals: &Totals) -> Option<f64> {
    (totals.is_complete() && totals.estimated_costs().is_empty() && totals.unpriced_calls() == 0)
        .then(|| {
            totals
                .recorded_usd()
                .or_else(|| (totals.calls() == 0).then_some(0.))
        })
        .flatten()
}

fn comparison(totals: &Totals, previous: Option<&Totals>, metric: Metric) -> Option<f64> {
    let previous = previous?;
    if metric == Metric::Tokens {
        return totals.token_change(previous);
    }
    let (current, previous) = if metric == Metric::Cost {
        (recorded_value(totals)?, recorded_value(previous)?)
    } else {
        (
            Metric::Sessions.value(totals)?,
            Metric::Sessions.value(previous)?,
        )
    };
    (previous > 0.).then(|| (current / previous - 1.) * 100.)
}

fn breakdown_value(totals: &Totals, metric: Metric) -> Option<f64> {
    match metric {
        Metric::Tokens => totals.tokens().total().map(|value| value as f64),
        Metric::Cost => metric.value(totals).or_else(|| {
            if totals.unpriced_calls() > 0
                || totals
                    .estimated_costs()
                    .iter()
                    .any(|(currency, estimate)| currency != "USD" || !estimate.is_complete())
            {
                return None;
            }
            let recorded = totals.recorded_usd();
            let estimated = totals
                .estimated_costs()
                .get("USD")
                .and_then(|estimate| estimate.total());
            match (recorded, estimated) {
                (None, None) => None,
                (recorded, estimated) => Some(recorded.unwrap_or(0.) + estimated.unwrap_or(0.)),
            }
        }),
        Metric::Sessions => {
            (totals.main_sessions() > 0 || totals.calls() > 0 || totals.is_complete())
                .then_some(totals.main_sessions() as f64)
        }
    }
}

fn activity_hover(day: &Day) -> String {
    let value = |metric| {
        let Some(value) = day.activity_value(metric) else {
            return "—".to_owned();
        };
        match metric {
            Metric::Cost => format!("${value:.2}"),
            Metric::Tokens => {
                let precision = if value >= 1_000_000. { 2 } else { 6 };
                let mut millions = format!("{:.*}", precision, value / 1_000_000.);
                millions.truncate(millions.trim_end_matches('0').trim_end_matches('.').len());
                millions.push('M');
                millions
            }
            Metric::Sessions => number(Some(value as u64)),
        }
    };
    t_fmt(
        L10nKey::StatisticsActivityValues,
        &[
            ("tokens", &value(Metric::Tokens)),
            ("cost", &value(Metric::Cost)),
            ("sessions", &value(Metric::Sessions)),
        ],
    )
}

fn detail(totals: &Totals) -> String {
    let empty = totals.calls() == 0 && totals.is_complete();
    let tokens = |value: Option<u64>| number(value.or_else(|| empty.then_some(0)));
    let native = t_fmt(
        L10nKey::StatisticsAnalysisValues,
        &[
            ("tokens", &tokens(totals.tokens().total())),
            (
                "cost",
                &money(totals.recorded_usd().or_else(|| empty.then_some(0.))),
            ),
            (
                "estimated",
                &totals
                    .estimated_usd()
                    .map(|v| format!("USD {v:.4}"))
                    .unwrap_or_else(|| "—".into()),
            ),
            ("sessions", &session_count(totals)),
            ("calls", &totals.calls().to_string()),
            ("cumulative", &totals.cumulative_records().to_string()),
            ("unpriced", &totals.unpriced_calls().to_string()),
            ("reasoning", &tokens(totals.tokens().reasoning())),
            ("input", &tokens(totals.tokens().input())),
            ("output", &tokens(totals.tokens().output())),
            ("read", &tokens(totals.tokens().cache_read())),
            ("write", &tokens(totals.tokens().cache_write())),
            (
                "status",
                t(if totals.is_complete() {
                    L10nKey::StatisticsComplete
                } else {
                    L10nKey::StatisticsPartial
                }),
            ),
        ],
    );
    let estimates = totals
        .estimated_costs()
        .iter()
        .map(|(currency, estimate)| {
            t_fmt(
                L10nKey::StatisticsPriceEstimate,
                &[
                    ("currency", currency),
                    (
                        "custom",
                        &estimate
                            .custom
                            .map(|v| format!("{v:.6}"))
                            .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into()),
                    ),
                    (
                        "catalog",
                        &estimate
                            .catalog
                            .map(|v| format!("{v:.6}"))
                            .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into()),
                    ),
                    ("priced", &estimate.priced_tokens.to_string()),
                    ("unpriced", &estimate.unpriced_tokens.to_string()),
                    ("partial", &estimate.partial_calls.to_string()),
                ],
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if estimates.is_empty() {
        native
    } else {
        format!("{native}\n{estimates}")
    }
}

fn issue_text(reason: &str) -> String {
    let key = if reason.ends_with(" source is still scanning") {
        Some(L10nKey::StatisticsLoading)
    } else if reason.starts_with("Hermes public projects.tree excludes") {
        Some(L10nKey::StatisticsHermesCoverage)
    } else if reason.starts_with("Hermes empty response") {
        Some(L10nKey::StatisticsHermesEmpty)
    } else if reason.starts_with("Hermes global 501-session")
        || reason.starts_with("Hermes project preview window")
    {
        Some(L10nKey::StatisticsHermesWindow)
    } else if reason.starts_with("Hermes response profile differs") {
        Some(L10nKey::StatisticsHermesProfile)
    } else if reason.starts_with("Hermes overlapping native lineage") {
        Some(L10nKey::StatisticsHermesLineage)
    } else if reason.starts_with("Hermes stored usage has no reliable") {
        Some(L10nKey::StatisticsHermesTime)
    } else {
        None
    };
    key.map(|key| t(key).to_string())
        .unwrap_or_else(|| reason.to_owned())
}

fn range_label(window: &DateWindow) -> String {
    match (window.start(), window.end()) {
        (Some(start), Some(end)) => {
            let start_str = chrono::DateTime::from_timestamp(start, 0)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d")
                        .to_string()
                })
                .unwrap_or_else(|| "—".into());
            let end_str = chrono::DateTime::from_timestamp(end - 1, 0)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d")
                        .to_string()
                })
                .unwrap_or_else(|| "—".into());
            format!("{start_str} — {end_str}")
        }
        _ => t(L10nKey::StatisticsAll).into(),
    }
}

fn statistics_settings_path() -> Option<std::path::PathBuf> {
    lyrel_foundation::core::config::config_dir_path()
        .map(|dir| dir.join("statistics-settings.json"))
}

fn load_statistics_settings_from_disk() -> StoredStatisticsFile {
    let Some(path) = statistics_settings_path() else {
        return StoredStatisticsFile::default();
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return StoredStatisticsFile::default();
    };
    serde_json::from_slice::<StoredStatisticsFile>(&bytes).unwrap_or_default()
}

fn save_statistics_settings_to_disk(
    pricing: &Pricing,
    sources: &SourceBindings,
) -> Result<(), String> {
    pricing.validate()?;
    let path = statistics_settings_path()
        .ok_or_else(|| "Configuration directory unavailable".to_string())?;
    let mut root = std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    let pricing_val = serde_json::to_value(pricing).map_err(|e| e.to_string())?;
    let sources_val = serde_json::to_value(sources).map_err(|e| e.to_string())?;
    if let Some(map) = root.as_object_mut() {
        map.insert("pricing".to_string(), pricing_val);
        map.insert("sources".to_string(), sources_val);
    }
    let bytes = serde_json::to_vec_pretty(&root).map_err(|e| e.to_string())?;
    lyrel_foundation::core::config::write_atomic_private(&path, &bytes).map_err(|e| e.to_string())
}

fn excluded_bindings_for_host(sources: &SourceBindings, host: HostId) -> Vec<SourceBinding> {
    let Ok(val) = serde_json::to_value(sources) else {
        return Vec::new();
    };
    let Some(arr) = val.get("excluded").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<SourceBinding>(item.clone()).ok())
        .filter(|b| b.host == host.0)
        .collect()
}

fn restore_excluded_binding(sources: &mut SourceBindings, target: &SourceBinding) -> bool {
    let Ok(mut val) = serde_json::to_value(&*sources) else {
        return false;
    };
    let Some(arr) = val.get_mut("excluded").and_then(|v| v.as_array_mut()) else {
        return false;
    };
    let before = arr.len();
    let target_key = target.key();
    arr.retain(|item| {
        serde_json::from_value::<SourceBinding>(item.clone())
            .map(|b| b.key() != target_key)
            .unwrap_or(true)
    });
    if arr.len() == before {
        return false;
    }
    if let Ok(updated) = serde_json::from_value::<SourceBindings>(val) {
        *sources = updated;
        true
    } else {
        false
    }
}

fn format_catalog_time(timestamp: Option<i64>) -> String {
    timestamp
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string()
        })
        .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into())
}

fn fetch_public_catalog_bytes() -> Result<Vec<u8>, String> {
    use gpui_kit::http_client::HttpClient as _;
    use smol::io::AsyncReadExt as _;

    let client =
        reqwest_client::ReqwestClient::user_agent(concat!("lyrel/", env!("CARGO_PKG_VERSION")))
            .map_err(|_| "Public catalog HTTP client initialization failed".to_string())?;

    let req = gpui_kit::http_client::Request::get(CATALOG_URL)
        .header("Accept", "application/json")
        .body(gpui_kit::http_client::AsyncBody::default())
        .map_err(|_| "Public catalog request failed".to_string())?;

    smol::block_on(async move {
        let mut resp = client
            .send(req)
            .await
            .map_err(|_| "Public catalog network request failed".to_string())?;
        let status = resp.status().as_u16();
        if status != 200 {
            return Err(format!("Public catalog HTTP {status}"));
        }
        let mut body = Vec::new();
        resp.body_mut()
            .read_to_end(&mut body)
            .await
            .map_err(|_| "Public catalog response read failed".to_string())?;
        if body.len() > 32 * 1024 * 1024 {
            return Err("Public catalog response exceeds 32 MiB".to_string());
        }
        Ok(body)
    })
}

impl SettingsView {
    fn ensure_stats_settings_loaded(&mut self) {
        if !self.page_statistics.settings_loaded {
            let stored = load_statistics_settings_from_disk();
            self.page_statistics.pricing = stored.pricing;
            self.page_statistics.sources = stored.sources;
            self.page_statistics.settings_loaded = true;
        }
    }

    fn apply_pricing_to_cached_snapshots(&mut self) {
        let pricing = self.page_statistics.pricing.clone();
        for snap in self.page_statistics.snapshots.values_mut() {
            snap.apply_pricing(pricing.clone());
        }
    }

    fn ensure_selected_host_stats_loaded(&mut self, cx: &mut Context<Self>) {
        let host_id = self.page_statistics.selected_host;
        if self.page_statistics.snapshots.contains_key(&host_id)
            || self.page_statistics.loading_host == Some(host_id)
            || self.page_statistics.scan_error.is_some()
        {
            return;
        }
        self.start_stats_scan(cx);
    }

    fn start_stats_scan(&mut self, cx: &mut Context<Self>) {
        self.ensure_stats_settings_loaded();
        let host_id = self.page_statistics.selected_host;
        let Some(host) = HostRegistry::lookup(cx, host_id) else {
            self.page_statistics.loading_host = None;
            self.page_statistics.scan_error = Some(t(L10nKey::StatisticsOffline).into());
            cx.notify();
            return;
        };
        self.page_statistics.scan_revision = self.page_statistics.scan_revision.wrapping_add(1);
        let revision = self.page_statistics.scan_revision;
        self.page_statistics.loading_host = Some(host_id);
        self.page_statistics.scan_error = None;
        let sources = self.page_statistics.sources.clone();
        let pricing = self.page_statistics.pricing.clone();
        let launch = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut cache = StatisticsCache::default();
                    let mut discovered = Vec::new();
                    let mut discovery_issues = Vec::new();
                    for slug in ["omp", "pi", "kimi", "hermes", "opencode"] {
                        match cache.discover(&*host, slug, &launch) {
                            Ok(found) => discovered.extend(found),
                            Err(err) => {
                                discovery_issues
                                    .push((std::path::PathBuf::from(slug), err.to_string()));
                            }
                        }
                    }
                    let resolved = sources.resolve_for_host(&*host, discovered, &launch);
                    let mut snap =
                        lyrel_insights::statistics::scan(&*host, &resolved.sources, &mut cache)
                            .map_err(|e| e.to_string())?;
                    for (path, reason) in discovery_issues {
                        snap = snap.with_issue(path, reason);
                    }
                    for issue in resolved.issues {
                        snap = snap.with_issue(
                            std::path::PathBuf::from(&issue.binding.selector),
                            issue.reason,
                        );
                    }
                    snap.apply_pricing(pricing);
                    Ok::<_, String>((snap, resolved.bindings))
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_statistics.scan_revision != revision {
                    return;
                }
                this.page_statistics.loading_host = None;
                match result {
                    Ok((mut snap, bindings)) => {
                        snap.apply_pricing(this.page_statistics.pricing.clone());
                        this.page_statistics.snapshots.insert(host_id, snap);
                        this.page_statistics
                            .resolved_bindings
                            .insert(host_id, bindings);
                        this.page_statistics.scan_error = None;
                    }
                    Err(err) => {
                        this.page_statistics.scan_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_custom_source(&mut self, cx: &mut Context<Self>) {
        if self.page_statistics.source_busy {
            return;
        }
        let selector = self
            .page_statistics
            .source_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if selector.is_empty() {
            return;
        }
        let host_id = self.page_statistics.selected_host;
        let Some(host) = HostRegistry::lookup(cx, host_id) else {
            self.page_statistics.source_error = Some(t(L10nKey::StatisticsOffline).into());
            cx.notify();
            return;
        };
        let agent = self.page_statistics.source_agent;
        let launch = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        let mut next_sources = self.page_statistics.sources.clone();
        let pricing = self.page_statistics.pricing.clone();

        self.page_statistics.source_busy = true;
        self.page_statistics.source_error = None;
        self.page_statistics.source_status = None;
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    next_sources
                        .add(&*host, agent, &selector, &launch)
                        .map_err(|e| e.to_string())?;
                    save_statistics_settings_to_disk(&pricing, &next_sources)?;
                    Ok::<_, String>(next_sources)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.page_statistics.source_busy = false;
                match result {
                    Ok(updated) => {
                        this.page_statistics.sources = updated;
                        this.page_statistics.source_editing = false;
                        this.page_statistics.source_input = None;
                        this.page_statistics.source_error = None;
                        this.page_statistics.snapshots.remove(&host_id);
                        this.start_stats_scan(cx);
                    }
                    Err(err) => {
                        this.page_statistics.source_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn check_source_binding(&mut self, binding: SourceBinding, cx: &mut Context<Self>) {
        if self.page_statistics.source_busy {
            return;
        }
        let host_id = HostId(binding.host);
        let Some(host) = HostRegistry::lookup(cx, host_id) else {
            self.page_statistics.source_error = Some(t(L10nKey::StatisticsOffline).into());
            cx.notify();
            return;
        };
        let launch = cx
            .try_global::<Config>()
            .map(|c| c.agent_launch.clone())
            .unwrap_or_default();
        let sources = self.page_statistics.sources.clone();

        self.page_statistics.source_busy = true;
        self.page_statistics.source_error = None;
        self.page_statistics.source_status = None;
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    sources
                        .check(&*host, &binding, &launch)
                        .map(|_| ())
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.page_statistics.source_busy = false;
                match result {
                    Ok(()) => {
                        this.page_statistics.source_status =
                            Some(t(L10nKey::StatisticsSourceChecked).into());
                        this.page_statistics.snapshots.remove(&host_id);
                        this.start_stats_scan(cx);
                    }
                    Err(err) => {
                        this.page_statistics.source_error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_source_binding(&mut self, binding: SourceBinding, cx: &mut Context<Self>) {
        let host_id = HostId(binding.host);
        let mut next_sources = self.page_statistics.sources.clone();
        next_sources.remove(&binding);
        match save_statistics_settings_to_disk(&self.page_statistics.pricing, &next_sources) {
            Ok(()) => {
                self.page_statistics.sources = next_sources;
                self.page_statistics.source_error = None;
                self.page_statistics.source_status = None;
                self.page_statistics.snapshots.remove(&host_id);
                self.start_stats_scan(cx);
            }
            Err(err) => {
                self.page_statistics.source_error = Some(err);
            }
        }
        cx.notify();
    }

    fn restore_source_binding(&mut self, binding: SourceBinding, cx: &mut Context<Self>) {
        let host_id = HostId(binding.host);
        let mut next_sources = self.page_statistics.sources.clone();
        if !restore_excluded_binding(&mut next_sources, &binding) {
            return;
        }
        match save_statistics_settings_to_disk(&self.page_statistics.pricing, &next_sources) {
            Ok(()) => {
                self.page_statistics.sources = next_sources;
                self.page_statistics.source_error = None;
                self.page_statistics.source_status = None;
                self.page_statistics.snapshots.remove(&host_id);
                self.start_stats_scan(cx);
            }
            Err(err) => {
                self.page_statistics.source_error = Some(err);
            }
        }
        cx.notify();
    }

    fn fetch_stats_catalog(&mut self, cx: &mut Context<Self>) {
        if self.page_statistics.catalog_busy || !self.page_statistics.pricing.public_enabled {
            return;
        }
        self.page_statistics.catalog_busy = true;
        self.page_statistics.price_error = None;
        let mut pricing = self.page_statistics.pricing.clone();
        let sources = self.page_statistics.sources.clone();
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let now = chrono::Utc::now().timestamp();
                    let fetch_res = fetch_public_catalog_bytes()
                        .and_then(|bytes| pricing.update_catalog(&bytes, now));
                    if let Err(err) = &fetch_res {
                        pricing.catalog_failed(now, err.clone());
                    }
                    let save_res = save_statistics_settings_to_disk(&pricing, &sources);
                    (pricing, fetch_res, save_res)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.page_statistics.catalog_busy = false;
                let (updated_pricing, _fetch_res, save_res) = result;
                this.page_statistics.pricing = updated_pricing;
                if let Err(err) = save_res {
                    this.page_statistics.price_error = Some(err);
                }
                this.apply_pricing_to_cached_snapshots();
                cx.notify();
            });
        })
        .detach();
    }

    fn stats_dropdown(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        anchor: gpui_kit::Anchor,
        items: Vec<(
            SharedString,
            bool,
            Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>,
        )>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity().downgrade();
        Button::new(id)
            .label(label)
            .small()
            .ghost()
            .dropdown_menu_with_anchor(anchor, move |mut menu, _, _| {
                for (item_label, checked, on_pick) in &items {
                    let entity = entity.clone();
                    let on_pick = on_pick.clone();
                    menu = menu.item(
                        PopupMenuItem::new(item_label.clone())
                            .checked(*checked)
                            .on_click(move |_, window, cx| {
                                let _ = entity.update(cx, |this, cx| on_pick(this, window, cx));
                            }),
                    );
                }
                menu
            })
            .into_any_element()
    }

    fn render_stats_composition(
        &self,
        totals: Option<&Totals>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let tokens = totals.map(Totals::tokens);
        let parts = [
            (L10nKey::StatisticsInput, tokens.and_then(|v| v.input())),
            (L10nKey::StatisticsOutput, tokens.and_then(|v| v.output())),
            (
                L10nKey::StatisticsCacheRead,
                tokens.and_then(|v| v.cache_read()),
            ),
            (
                L10nKey::StatisticsCacheWrite,
                tokens.and_then(|v| v.cache_write()),
            ),
        ];
        let sum = parts
            .iter()
            .try_fold(0_u64, |acc, (_, value)| acc.checked_add((*value)?));
        let total = totals
            .and_then(|v| v.tokens().total())
            .filter(|v| *v > 0 && Some(*v) == sum);
        let colors = [
            cx.theme().primary,
            cx.theme().primary.opacity(0.7),
            cx.theme().primary.opacity(0.3),
            cx.theme().foreground.opacity(0.65),
        ];
        let segments: Vec<AnyElement> = parts
            .iter()
            .zip(colors)
            .enumerate()
            .filter_map(|(ix, ((_, value), color))| {
                let target = total.zip(*value).map_or(0.0_f32, |(total, value)| {
                    (value as f32 / total as f32).clamp(0., 1.)
                });
                let seg_id = SharedString::from(format!("statistics-composition-segment-{ix}"));
                let ratio = gpui_kit::base::transition(
                    seg_id.clone(),
                    target,
                    chart_transition(cx),
                    window,
                    cx,
                );
                (ratio > 0.0005).then(|| {
                    div()
                        .id(seg_id)
                        .test_support()
                        .h_full()
                        .w(relative(ratio.clamp(0., 1.)))
                        .bg(color)
                        .into_any_element()
                })
            })
            .collect();
        let bar = h_flex()
            .id("statistics-token-composition")
            .role(gpui_kit::Role::Group)
            .aria_label(
                total
                    .map(|value| {
                        if totals.is_some_and(|totals| !totals.is_complete()) {
                            t_fmt(
                                L10nKey::StatisticsObservedTokens,
                                &[("value", &number(Some(value)))],
                            )
                        } else {
                            format!("{}: {}", t(L10nKey::StatisticsTokens), number(Some(value)))
                        }
                    })
                    .unwrap_or_else(|| t(L10nKey::StatisticsCompositionUnavailable).into()),
            )
            .h(fs(6.))
            .w_full()
            .rounded(fs(3.))
            .overflow_hidden()
            .bg(tk.k08)
            .children(segments)
            .test_support();
        v_flex()
            .gap(fs(4.))
            .child(bar)
            .child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .gap(fs(4.))
                    .text_size(fs(11.))
                    .text_color(tk.k5)
                    .children(
                        parts
                            .into_iter()
                            .zip(colors)
                            .map(|((label, value), color)| {
                                let value = total.zip(value).map_or_else(
                                    || compact(value),
                                    |(total, value)| {
                                        format!("{:.0}%", value as f64 / total as f64 * 100.)
                                    },
                                );
                                h_flex()
                                    .items_center()
                                    .gap(fs(2.))
                                    .child(div().size(fs(4.)).rounded_full().bg(color))
                                    .child(format!("{} {value}", t(label)))
                            }),
                    ),
            )
            .when(total.is_none(), |el| {
                el.child(
                    div()
                        .text_size(fs(11.5))
                        .text_color(tk.k5)
                        .child(t(L10nKey::StatisticsCompositionUnavailable)),
                )
            })
            .into_any_element()
    }

    fn render_stats_mini_trend(
        &self,
        analysis: Option<&Analysis>,
        metric: Metric,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let today = chrono::Local::now().date_naive();
        let days: Vec<_> = analysis
            .filter(|a| a.agent_filter().is_none())
            .into_iter()
            .flat_map(|a| a.days())
            .filter(|day| day.is_in_range() && day.date() <= today)
            .map(|day| {
                (
                    day.date(),
                    if metric == Metric::Cost {
                        recorded_value(day.totals())
                    } else {
                        day.value(metric)
                    },
                )
            })
            .collect();
        let has_segment = days
            .windows(2)
            .any(|pair| pair.iter().all(|(_, value)| value.is_some()));
        let caption = if has_segment {
            t_fmt(
                L10nKey::StatisticsDailyTrendCompact,
                &[
                    ("start", &days.first().unwrap().0.to_string()),
                    ("end", &days.last().unwrap().0.to_string()),
                ],
            )
        } else {
            t(L10nKey::StatisticsTrendUnavailable).to_owned()
        };
        let color = if metric == Metric::Cost {
            cx.theme().primary
        } else {
            tk.k5
        };
        let id = if metric == Metric::Cost {
            "statistics-cost-trend"
        } else {
            "statistics-session-trend"
        };
        let mut region = v_flex()
            .id(id)
            .w_full()
            .min_w_0()
            .gap(fs(4.))
            .role(gpui_kit::Role::Group)
            .aria_label(caption.clone());
        if has_segment {
            let maximum = days
                .iter()
                .filter_map(|(_, value)| *value)
                .fold(0., f64::max);
            let animated_ratios: Vec<Option<f32>> = days
                .iter()
                .enumerate()
                .map(|(ix, (_, value))| {
                    let target = value.map_or(0.0_f32, |v| {
                        if maximum > 0. {
                            (v / maximum).clamp(0., 1.) as f32
                        } else {
                            0.
                        }
                    });
                    let animated = gpui_kit::base::transition(
                        SharedString::from(format!("{id}-{ix}")),
                        target,
                        chart_transition(cx),
                        window,
                        cx,
                    );
                    value.map(|_| animated.clamp(0., 1.))
                })
                .collect();
            region = region.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let mut path = PathBuilder::stroke(window.rem_size() / 16.);
                        let mut connected = false;
                        let last_ix = animated_ratios.len().saturating_sub(1).max(1) as f32;
                        for (ix, ratio) in animated_ratios.iter().enumerate() {
                            let Some(ratio) = ratio else {
                                connected = false;
                                continue;
                            };
                            let position = point(
                                bounds.left() + bounds.size.width * (ix as f32 / last_ix),
                                bounds.bottom()
                                    - window.rem_size() / 16.
                                    - (bounds.size.height - window.rem_size() / 8.) * *ratio,
                            );
                            if connected {
                                path.line_to(position);
                            } else {
                                path.move_to(position);
                            }
                            connected = true;
                        }
                        if let Ok(path) = path.build() {
                            window.paint_path(path, color);
                        }
                    },
                )
                .w_full()
                .h(fs(28.)),
            );
        } else {
            region = region.child(div().h(fs(28.)));
        }
        region
            .child(div().text_size(fs(11.5)).text_color(tk.k5).child(caption))
            .test_support()
            .into_any_element()
    }

    fn render_stats_tiles(
        &self,
        totals: Option<&Totals>,
        previous: Option<&Totals>,
        analysis: Option<&Analysis>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let metric = self.stats_metric;
        let expanded = self.stats_show_details;
        let tiles = h_flex()
            .id("statistics-tiles")
            .w_full()
            .min_w_0()
            .items_stretch()
            .flex_wrap()
            .gap(fs(12.))
            .children(
                [
                    (
                        "statistics-tile-tokens",
                        Metric::Tokens,
                        L10nKey::StatisticsTokens,
                    ),
                    (
                        "statistics-tile-cost",
                        Metric::Cost,
                        L10nKey::StatisticsCostCard,
                    ),
                    (
                        "statistics-tile-sessions",
                        Metric::Sessions,
                        L10nKey::StatisticsSessions,
                    ),
                ]
                .into_iter()
                .map(|(id, selected_metric, key)| {
                    let value = match selected_metric {
                        Metric::Tokens => totals
                            .map(|totals| match totals.tokens().total() {
                                Some(value) if totals.is_complete() => compact(Some(value)),
                                _ => totals
                                    .known_tokens()
                                    .map(|value| compact(Some(value)))
                                    .unwrap_or_else(|| "—".into()),
                            })
                            .unwrap_or_else(|| "—".into()),
                        Metric::Cost => totals
                            .and_then(Totals::recorded_usd)
                            .map(|v| format!("${v:.2}"))
                            .unwrap_or_else(|| "—".into()),
                        Metric::Sessions => totals.map(session_count).unwrap_or_else(|| "—".into()),
                    };
                    let change = totals
                        .and_then(|t| comparison(t, previous, selected_metric))
                        .map(|v| format!("{v:+.0}%"));
                    let comparison_hint = t_fmt(
                        L10nKey::StatisticsTokenDelta,
                        &[(
                            "change",
                            change
                                .as_deref()
                                .unwrap_or(t(L10nKey::StatisticsNotComparable)),
                        )],
                    );
                    let subtitle = match selected_metric {
                        Metric::Tokens
                            if totals.is_some_and(|totals| {
                                totals.known_tokens().is_some()
                                    && (!totals.is_complete() || totals.tokens().total().is_none())
                            }) =>
                        {
                            t(L10nKey::StatisticsObservedValues).to_owned()
                        }
                        Metric::Tokens => t_fmt(
                            L10nKey::StatisticsSessionAverage,
                            &[(
                                "value",
                                &totals
                                    .and_then(Totals::average_tokens)
                                    .map(|v| compact(Some(v.round() as u64)))
                                    .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into()),
                            )],
                        ),
                        Metric::Cost => t_fmt(
                            L10nKey::StatisticsRecordedSubtotal,
                            &[(
                                "count",
                                &totals
                                    .map(|v| v.unpriced_calls().to_string())
                                    .unwrap_or_else(|| "—".into()),
                            )],
                        ),
                        Metric::Sessions => t_fmt(
                            L10nKey::StatisticsRecordCount,
                            &[
                                (
                                    "calls",
                                    &totals
                                        .map(|v| v.calls().to_string())
                                        .unwrap_or_else(|| "—".into()),
                                ),
                                (
                                    "cumulative",
                                    &totals
                                        .map(|v| v.cumulative_records().to_string())
                                        .unwrap_or_else(|| "—".into()),
                                ),
                            ],
                        ),
                    };
                    let visualization = if selected_metric == Metric::Tokens {
                        self.render_stats_composition(totals, window, cx)
                    } else {
                        self.render_stats_mini_trend(analysis, selected_metric, window, cx)
                    };
                    let content = v_flex()
                        .w_full()
                        .min_w_0()
                        .min_h(fs(116.))
                        .gap(fs(4.))
                        .whitespace_normal()
                        .text_left()
                        .child(
                            h_flex()
                                .w_full()
                                .justify_between()
                                .gap(fs(4.))
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(t(key))
                                .when_some(change, |row, change| row.child(change)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("{id}-value")))
                                .text_size(fs(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tk.fg)
                                .child(value),
                        )
                        .when(totals.is_some(), |content| {
                            content
                                .child(div().text_size(fs(12.)).text_color(tk.k5).child(subtitle))
                                .child(div().mt_auto().pt(fs(8.)).child(visualization))
                        });
                    Button::new(id)
                        .ghost()
                        .h_auto()
                        .flex_grow(1.)
                        .flex_shrink(1.)
                        .flex_basis(fs(176.))
                        .min_w_0()
                        .min_h(fs(140.))
                        .p(fs(12.))
                        .rounded_lg()
                        .bg(tk.k06)
                        .selected(metric == selected_metric)
                        .accessibility_label(t(key))
                        .tooltip(comparison_hint)
                        .child(content)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stats_metric = selected_metric;
                            cx.notify();
                        }))
                        .into_any_element()
                }),
            );
        let mut summary = v_flex().min_w_0().gap(fs(4.)).child(tiles);
        if let Some(totals) = totals {
            summary = summary.child(
                h_flex().justify_end().child(
                    Button::new("statistics-summary-details")
                        .label(t(L10nKey::StatisticsSummaryDetails))
                        .small()
                        .ghost()
                        .selected(expanded)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.stats_show_details = !expanded;
                            cx.notify();
                        })),
                ),
            );
            if expanded {
                let description = detail(totals);
                let detail_box = div()
                    .id("statistics-summary-values")
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .role(gpui_kit::Role::Group)
                    .aria_label(description.clone())
                    .whitespace_normal()
                    .child(description)
                    .test_support();
                let detail_el: AnyElement = if crate::ui::motion::is_reduced(cx) {
                    detail_box.into_any_element()
                } else {
                    let offset =
                        crate::ui::motion::rem_px(crate::ui::motion::CONTEXT_NUDGE, window);
                    let anim = gpui_kit::Animation::new(crate::ui::motion::animation_duration_ms(
                        crate::ui::motion::CARD_EXPAND_MS,
                        cx,
                    ))
                    .with_easing(gpui_kit::ease_out_quint());
                    detail_box
                        .with_animation("stats-details-expand", anim, move |el, delta| {
                            el.opacity(delta).mt(-offset * (1.0 - delta))
                        })
                        .into_any_element()
                };
                summary = summary.child(detail_el);
            }
        }
        summary.into_any_element()
    }

    fn render_stats_activity(
        &self,
        snap: &Snapshot,
        analysis: Option<&Analysis>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let accent = cx.theme().primary;
        let today = chrono::Local::now().date_naive();
        let cur_year = self.stats_year;
        let cur_metric = self.stats_metric;
        let is_zh = current_language_code() == "zh-CN";

        let mut agents: Vec<String> = snap
            .sources()
            .iter()
            .map(|s| s.agent().to_owned())
            .collect();
        agents.sort();
        agents.dedup();

        let mut agent_items: Vec<(
            SharedString,
            bool,
            Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)>,
        )> = vec![(
            t(L10nKey::StatisticsAllAgents).into(),
            self.stats_agent_filter.is_none(),
            Rc::new(|this, _, cx| {
                this.stats_agent_filter = None;
                this.page_statistics.common_page = 0;
                cx.notify();
            }),
        )];
        for agent in agents {
            let checked = self.stats_agent_filter.as_deref() == Some(agent.as_str());
            let label: SharedString = agent_label(&agent).to_owned().into();
            agent_items.push((
                label,
                checked,
                Rc::new(move |this, _, cx| {
                    this.stats_agent_filter = Some(agent.clone());
                    this.page_statistics.common_page = 0;
                    cx.notify();
                }),
            ));
        }
        let agent_menu = self.stats_dropdown(
            "statistics-analysis-agent",
            self.stats_agent_filter
                .as_deref()
                .map(agent_label)
                .unwrap_or(t(L10nKey::StatisticsAllAgents)),
            gpui_kit::Anchor::TopLeft,
            agent_items,
            cx,
        );

        let metric_items = [Metric::Tokens, Metric::Cost, Metric::Sessions]
            .into_iter()
            .map(|m| {
                let checked = cur_metric == m;
                let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                    Rc::new(move |this, _, cx| {
                        this.stats_metric = m;
                        cx.notify();
                    });
                (SharedString::from(t(metric_key(m))), checked, cb)
            })
            .collect();
        let metric_menu = self.stats_dropdown(
            "statistics-analysis-metric",
            t(metric_key(cur_metric)),
            gpui_kit::Anchor::TopRight,
            metric_items,
            cx,
        );

        let year_controls = h_flex()
            .items_center()
            .gap(fs(4.))
            .child(
                Button::new("statistics-year-previous")
                    .label("‹")
                    .small()
                    .ghost()
                    .accessibility_label(t(L10nKey::StatisticsPreviousYear))
                    .disabled(cur_year <= 1)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stats_year -= 1;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(fs(13.))
                    .text_color(tk.fg)
                    .child(cur_year.to_string()),
            )
            .child(
                Button::new("statistics-year-next")
                    .label("›")
                    .small()
                    .ghost()
                    .accessibility_label(t(L10nKey::StatisticsNextYear))
                    .disabled(cur_year >= today.year())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stats_year += 1;
                        cx.notify();
                    })),
            );

        let mut activity = v_flex()
            .id("statistics-activity")
            .min_w_0()
            .w_full()
            .gap(fs(8.))
            .py(fs(12.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .items_start()
                    .gap(fs(8.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(fs(2.))
                            .child(
                                div()
                                    .text_size(fs(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.fg)
                                    .child(t(L10nKey::StatisticsActivity)),
                            )
                            .child(div().text_size(fs(12.)).text_color(tk.k5).child(t_fmt(
                                L10nKey::StatisticsActivityCaption,
                                &[("metric", t(metric_key(cur_metric)))],
                            ))),
                    )
                    .child(metric_menu),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .items_center()
                    .gap(fs(8.))
                    .child(agent_menu)
                    .child(year_controls),
            );

        let Some(analysis) = analysis else {
            return activity.into_any_element();
        };

        if !analysis.has_sources() {
            activity = activity.child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::StatisticsNoAnalysisSources)),
            );
        }

        let maximum = analysis
            .days()
            .iter()
            .filter(|day| day.date() <= today)
            .filter_map(|day| day.activity_value(cur_metric))
            .fold(0., f64::max);
        let offset = analysis
            .days()
            .first()
            .map_or(0, |d| d.date().weekday().num_days_from_monday() as usize);
        let weeks = (offset + analysis.days().len()).div_ceil(7);

        let columns: Vec<AnyElement> = (0..weeks)
            .map(|week| {
                let first = (week * 7).saturating_sub(offset);
                let month = analysis
                    .days()
                    .get(first)
                    .filter(|day| week == 0 || (day.date().month() != 1 && day.date().day() <= 7))
                    .map(|day| day.date().format("%m").to_string())
                    .unwrap_or_default();
                v_flex()
                    .id(("statistics-week", week))
                    .test_support()
                    .flex_none()
                    .w(fs(12.))
                    .gap(fs(2.))
                    .child(
                        div()
                            .h(fs(16.))
                            .whitespace_nowrap()
                            .text_size(fs(11.5))
                            .text_color(tk.k5)
                            .child(month),
                    )
                    .children((0..7).map(|weekday| {
                        let day = (week * 7 + weekday)
                            .checked_sub(offset)
                            .and_then(|ix| analysis.days().get(ix));
                        let Some(day) = day else {
                            return div().h(fs(12.)).w_full().into_any_element();
                        };
                        let date = day.date();
                        if date > today {
                            return div().h(fs(12.)).w_full().into_any_element();
                        }
                        let value = day.activity_value(cur_metric);
                        let background = match value {
                            Some(v) if v > 0. && maximum > 0. => {
                                accent.opacity(0.2 + 0.8 * (v / maximum) as f32)
                            }
                            _ => tk.k06,
                        };
                        let description = activity_hover(day);
                        let name = format!("{date}\n{description}");
                        let is_selected = self.stats_selected_day == Some(date);
                        Button::new(SharedString::from(format!("statistics-day-{date}")))
                            .ghost()
                            .xsmall()
                            .tab_stop(false)
                            .h(fs(12.))
                            .w_full()
                            .min_w_0()
                            .p_0()
                            .rounded_sm()
                            .bg(background)
                            .border_1()
                            .border_color(if is_selected {
                                accent
                            } else if day.is_in_range()
                                && (!day.totals().is_complete() || value.is_none())
                            {
                                cx.theme().border
                            } else {
                                background
                            })
                            .when(!day.is_in_range(), |b| b.opacity(0.35))
                            .accessibility_label(name)
                            .tooltip(description)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stats_selected_day = if this.stats_selected_day == Some(date) {
                                    None
                                } else {
                                    Some(date)
                                };
                                cx.notify();
                            }))
                            .into_any_element()
                    }))
                    .into_any_element()
            })
            .collect();

        let weekdays = v_flex()
            .id("statistics-weekdays")
            .test_support()
            .flex_none()
            .whitespace_nowrap()
            .gap(fs(2.))
            .child(div().h(fs(16.)))
            .children(
                t(L10nKey::StatisticsWeekdays)
                    .split_whitespace()
                    .map(|label| {
                        div()
                            .h(fs(12.))
                            .line_height(fs(12.))
                            .text_size(fs(11.))
                            .text_color(tk.k5)
                            .child(label.to_owned())
                    }),
            );

        let calendar_scroll = &self.page_statistics.calendar_scroll;
        let grid = v_flex()
            .id("statistics-calendar")
            .relative()
            .min_w_0()
            .gap(fs(6.))
            .flex_shrink_0()
            .rounded(fs(6.))
            .border_1()
            .border_color(tk.k06)
            .p(fs(4.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_start()
                    .gap(fs(2.))
                    .child(weekdays)
                    .child(
                        v_flex()
                            .w_full()
                            .flex_1()
                            .min_w_0()
                            .gap(fs(2.))
                            .child(
                                h_flex()
                                    .id("statistics-year-weeks")
                                    .test_support()
                                    .w_full()
                                    .min_w_0()
                                    .items_start()
                                    .overflow_x_scroll()
                                    .track_scroll(calendar_scroll)
                                    .gap(fs(2.))
                                    .children(columns),
                            )
                            .child(
                                div()
                                    .id("statistics-calendar-track")
                                    .test_support()
                                    .relative()
                                    .w_full()
                                    .h(Scrollbar::width())
                                    .child(
                                        Scrollbar::horizontal(calendar_scroll)
                                            .viewport_from_layout(),
                                    ),
                            ),
                    ),
            );

        // Preserve next's interactive day summary alongside main's Less..More legend.
        let selected_day_summary = self.stats_selected_day.and_then(|sel| {
            let day = analysis.days().iter().find(|d| d.date() == sel)?;
            let dt = day.totals();
            let t_tok = dt.tokens().total().or_else(|| dt.known_tokens());
            let t_usd = dt.recorded_usd().or_else(|| dt.estimated_usd());
            Some(if is_zh {
                format!(
                    "{} · Token {} · 费用 {} · {} 会话",
                    sel.format("%Y-%m-%d"),
                    compact(t_tok),
                    t_usd.map_or_else(|| "—".into(), |v| format!("${v:.2}")),
                    dt.main_sessions()
                )
            } else {
                format!(
                    "{} · Tokens {} · Cost {} · {} sessions",
                    sel.format("%Y-%m-%d"),
                    compact(t_tok),
                    t_usd.map_or_else(|| "—".into(), |v| format!("${v:.2}")),
                    dt.main_sessions()
                )
            })
        });

        activity
            .child(grid)
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .min_w_0()
                    .flex_wrap()
                    .gap(fs(8.))
                    .text_size(fs(11.5))
                    .text_color(tk.k5)
                    .child(div().child(selected_day_summary.unwrap_or_default()))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(fs(4.))
                            .child(t(L10nKey::StatisticsLess))
                            .children([0., 0.25, 0.5, 0.75, 1.].map(|level| {
                                div().size(fs(8.)).rounded(fs(2.)).bg(if level == 0. {
                                    tk.k06
                                } else {
                                    accent.opacity(level)
                                })
                            }))
                            .child(t(L10nKey::StatisticsMore)),
                    ),
            )
            .into_any_element()
    }

    fn render_stats_breakdown_row(
        &self,
        group: &Breakdown,
        table: bool,
        analysis: &Analysis,
        maximum: f64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let cur_metric = self.stats_metric;
        let raw_label = group.label().unwrap_or(t(L10nKey::StatisticsUnattributed));
        let label = if table {
            agent_label(group.agent())
        } else {
            raw_label
        };
        let context = format!(
            "{} · {} · {}",
            group.agent(),
            group.scope(),
            group.provider().unwrap_or("")
        );
        let totals = group.totals();
        let key = format!(
            "{table}:{}:{}:{}:{raw_label}",
            group.agent(),
            group.scope(),
            group.provider().unwrap_or("")
        );
        let expanded = self.page_statistics.expanded_breakdown.as_deref() == Some(&key);
        let metric_value = breakdown_value(totals, cur_metric);
        let share = metric_value
            .zip(breakdown_value(analysis.totals(), cur_metric))
            .filter(|(_, total)| *total > 0.)
            .map(|(value, total)| format!("{:.0}%", value / total * 100.))
            .unwrap_or_else(|| "—".into());
        let cost = breakdown_value(totals, Metric::Cost)
            .map(|v| {
                let estimated = totals
                    .estimated_costs()
                    .get("USD")
                    .and_then(|estimate| estimate.total())
                    .is_some();
                format!("{}${v:.2}", if estimated { "≈ " } else { "" })
            })
            .unwrap_or_else(|| "—".into());
        let primary_value = match cur_metric {
            Metric::Tokens => compact(totals.tokens().total()),
            Metric::Cost => cost.clone(),
            Metric::Sessions => session_count(totals),
        };
        let secondary = match cur_metric {
            Metric::Tokens => t_fmt(
                L10nKey::StatisticsRankContext,
                &[("cost", &cost), ("sessions", &session_count(totals))],
            ),
            Metric::Cost => t_fmt(
                L10nKey::StatisticsRankUsage,
                &[
                    ("tokens", &compact(totals.tokens().total())),
                    ("sessions", &session_count(totals)),
                ],
            ),
            Metric::Sessions => t_fmt(
                L10nKey::StatisticsRankSpend,
                &[
                    ("tokens", &compact(totals.tokens().total())),
                    ("cost", &cost),
                ],
            ),
        };
        let identity = h_flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(fs(6.))
            .when(table, |row| {
                row.child(
                    div()
                        .size(fs(6.))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(cx.theme().primary.opacity(agent_opacity(group.agent()))),
                )
            })
            .child(div().truncate().text_color(tk.fg).child(label.to_owned()));

        let row = if table {
            h_flex()
                .w_full()
                .min_w_0()
                .gap(fs(8.))
                .text_size(fs(12.))
                .child(identity)
                .child(
                    div()
                        .w(fs(48.))
                        .text_right()
                        .text_color(tk.fg)
                        .child(compact(totals.tokens().total())),
                )
                .child(
                    div()
                        .w(fs(64.))
                        .text_right()
                        .text_color(tk.k5)
                        .child(cost.clone()),
                )
                .child(
                    div()
                        .w(fs(40.))
                        .text_right()
                        .text_color(tk.k5)
                        .child(session_count(totals)),
                )
                .child(div().w(fs(32.)).text_right().text_color(tk.k5).child(share))
                .into_any_element()
        } else {
            let bar_id = SharedString::from(format!("statistics-breakdown-bar-{key}"));
            let target = metric_value
                .filter(|_| maximum > 0.)
                .map_or(0.0_f32, |value| (value / maximum).clamp(0., 1.) as f32);
            let ratio = gpui_kit::base::transition(
                bar_id.clone(),
                target,
                chart_transition(cx),
                window,
                cx,
            );
            v_flex()
                .w_full()
                .min_w_0()
                .gap(fs(4.))
                .child(
                    h_flex()
                        .min_w_0()
                        .gap(fs(6.))
                        .text_size(fs(12.))
                        .flex_wrap()
                        .child(identity)
                        .child(div().text_color(tk.k5).child(secondary))
                        .child(div().text_color(tk.fg).child(primary_value.clone())),
                )
                .child(
                    h_flex()
                        .w_full()
                        .h(fs(2.))
                        .rounded(fs(1.))
                        .overflow_hidden()
                        .bg(tk.k08)
                        .when(ratio > 0.0005, |bar| {
                            bar.child(
                                div()
                                    .id(bar_id)
                                    .test_support()
                                    .h_full()
                                    .w(relative(ratio.clamp(0., 1.)))
                                    .bg(tk.k5),
                            )
                        }),
                )
                .into_any_element()
        };

        let description = detail(totals);
        let content = v_flex()
            .w_full()
            .min_w_0()
            .gap(fs(8.))
            .whitespace_normal()
            .text_left()
            .child(row)
            .when(expanded, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "statistics-breakdown-detail:{key}"
                        )))
                        .text_size(fs(11.5))
                        .text_color(tk.k5)
                        .child(format!(
                            "{context}\n{description}\n{}",
                            t(L10nKey::StatisticsBreakdownScope)
                        )),
                )
            });

        Button::new(SharedString::from(format!("statistics-breakdown:{key}")))
            .ghost()
            .h_auto()
            .w_full()
            .min_w_0()
            .py(fs(6.))
            .px_0()
            .border_b_1()
            .border_color(cx.theme().border)
            .accessibility_label(format!(
                "{label} · {primary_value}\n{context}\n{description}"
            ))
            .tooltip(context)
            .child(content)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page_statistics.expanded_breakdown =
                    if expanded { None } else { Some(key.clone()) };
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_stats_agents(
        &self,
        analysis: &Analysis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let cur_metric = self.stats_metric;
        let agent_pages = analysis.agents().len().div_ceil(10).max(1);
        let agent_page = self.page_statistics.agent_page.min(agent_pages - 1);

        let agent_bars: Vec<AnyElement> = analysis
            .agents()
            .iter()
            .filter_map(|group| {
                let total = breakdown_value(analysis.totals(), cur_metric).filter(|v| *v > 0.)?;
                let value = breakdown_value(group.totals(), cur_metric)?;
                let bar_id =
                    SharedString::from(format!("statistics-agent-share-{}", group.agent()));
                let target = (value / total).clamp(0., 1.) as f32;
                let ratio = gpui_kit::base::transition(
                    bar_id.clone(),
                    target,
                    chart_transition(cx),
                    window,
                    cx,
                );
                Some(
                    div()
                        .id(bar_id)
                        .test_support()
                        .h_full()
                        .w(relative(ratio.clamp(0., 1.)))
                        .bg(cx.theme().primary.opacity(agent_opacity(group.agent())))
                        .into_any_element(),
                )
            })
            .collect();

        v_flex()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(fs(320.))
            .min_w_0()
            .gap(fs(8.))
            .py(fs(12.))
            .child(
                div()
                    .text_size(fs(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(t(L10nKey::StatisticsAgents)),
            )
            .child(
                h_flex()
                    .h(fs(6.))
                    .w_full()
                    .rounded(fs(3.))
                    .overflow_hidden()
                    .bg(tk.k08)
                    .children(agent_bars),
            )
            .child(
                h_flex()
                    .gap(fs(8.))
                    .text_size(fs(11.5))
                    .text_color(tk.k5)
                    .child(div().flex_1().min_w_0().child(t(L10nKey::StatisticsAgent)))
                    .child(
                        div()
                            .w(fs(48.))
                            .text_right()
                            .child(t(L10nKey::StatisticsTokens)),
                    )
                    .child(
                        div()
                            .w(fs(64.))
                            .text_right()
                            .child(t(L10nKey::StatisticsCostCard)),
                    )
                    .child(
                        div()
                            .w(fs(40.))
                            .text_right()
                            .child(t(L10nKey::StatisticsSessionColumn)),
                    )
                    .child(
                        div()
                            .w(fs(32.))
                            .text_right()
                            .child(t(L10nKey::StatisticsShare)),
                    ),
            )
            .children(
                analysis
                    .agents()
                    .iter()
                    .skip(agent_page * 10)
                    .take(10)
                    .map(|group| {
                        self.render_stats_breakdown_row(group, true, analysis, 0., window, cx)
                    }),
            )
            .when(analysis.agents().is_empty(), |el| {
                el.child(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::StatisticsEmpty)),
                )
            })
            .when(agent_pages > 1, |el| {
                el.child(
                    h_flex()
                        .items_center()
                        .gap(fs(8.))
                        .child(
                            Button::new("statistics-agents-previous")
                                .label("‹")
                                .small()
                                .ghost()
                                .accessibility_label(t(L10nKey::StatisticsPreviousPage))
                                .disabled(agent_page == 0)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page_statistics.agent_page = agent_page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(format!("{} / {agent_pages}", agent_page + 1)),
                        )
                        .child(
                            Button::new("statistics-agents-next")
                                .label("›")
                                .small()
                                .ghost()
                                .accessibility_label(t(L10nKey::StatisticsNextPage))
                                .disabled(agent_page + 1 >= agent_pages)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page_statistics.agent_page = agent_page + 1;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_stats_common(
        &self,
        analysis: &Analysis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let cur_group = self.page_statistics.group;
        let cur_metric = self.stats_metric;
        let group_items = [GroupKind::Models, GroupKind::Projects]
            .into_iter()
            .map(|g| {
                let checked = cur_group == g;
                let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                    Rc::new(move |this, _, cx| {
                        this.page_statistics.group = g;
                        this.page_statistics.common_page = 0;
                        cx.notify();
                    });
                (SharedString::from(t(group_key(g))), checked, cb)
            })
            .collect();
        let groups_menu = self.stats_dropdown(
            "statistics-analysis-group",
            t(group_key(cur_group)),
            gpui_kit::Anchor::TopRight,
            group_items,
            cx,
        );

        let mut groups: Vec<&Breakdown> = match cur_group {
            GroupKind::Models => analysis.models(),
            GroupKind::Projects => analysis.projects(),
        }
        .iter()
        .collect();
        groups.sort_by(|a, b| {
            match (
                breakdown_value(a.totals(), cur_metric),
                breakdown_value(b.totals(), cur_metric),
            ) {
                (Some(a), Some(b)) => b.total_cmp(&a),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            }
        });
        let maximum = groups
            .iter()
            .filter_map(|group| breakdown_value(group.totals(), cur_metric))
            .fold(0., f64::max);
        let pages = groups.len().div_ceil(10).max(1);
        let page = self.page_statistics.common_page.min(pages - 1);

        v_flex()
            .flex_grow(1.)
            .flex_shrink(1.)
            .flex_basis(fs(280.))
            .min_w_0()
            .gap(fs(8.))
            .py(fs(12.))
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .gap(fs(8.))
                    .child(
                        div()
                            .text_size(fs(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.fg)
                            .child(t(L10nKey::StatisticsCommon)),
                    )
                    .child(groups_menu),
            )
            .children(groups.iter().skip(page * 10).take(10).map(|group| {
                self.render_stats_breakdown_row(group, false, analysis, maximum, window, cx)
            }))
            .when(groups.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(fs(12.))
                        .text_color(tk.k5)
                        .child(t(L10nKey::StatisticsEmpty)),
                )
            })
            .when(pages > 1, |common| {
                common.child(
                    h_flex()
                        .items_center()
                        .gap(fs(8.))
                        .child(
                            Button::new("statistics-group-previous")
                                .label("‹")
                                .small()
                                .ghost()
                                .accessibility_label(t(L10nKey::StatisticsPreviousPage))
                                .disabled(page == 0)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page_statistics.common_page = page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(format!("{} / {pages}", page + 1)),
                        )
                        .child(
                            Button::new("statistics-group-next")
                                .label("›")
                                .small()
                                .ghost()
                                .accessibility_label(t(L10nKey::StatisticsNextPage))
                                .disabled(page + 1 >= pages)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page_statistics.common_page = page + 1;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .into_any_element()
    }

    fn render_stats_management(
        &mut self,
        snap: Option<&Snapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let source_status = snap
            .map(|s| {
                t_fmt(
                    L10nKey::StatisticsSourceSummary,
                    &[
                        ("count", &s.sources().len().to_string()),
                        ("issues", &s.issues().len().to_string()),
                    ],
                )
            })
            .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into());
        let price_status = t_fmt(
            L10nKey::StatisticsPriceSummary,
            &[
                (
                    "count",
                    &self.page_statistics.pricing.custom.len().to_string(),
                ),
                (
                    "catalog",
                    t(if self.page_statistics.pricing.public_enabled {
                        L10nKey::StatisticsCatalogEnabled
                    } else {
                        L10nKey::StatisticsCatalogDisabled
                    }),
                ),
            ],
        );

        let open_surface = self.page_statistics.management_open;
        let mut cards = h_flex().items_stretch().flex_wrap().gap(fs(12.)).min_w_0();
        for (id, title, status, surface) in [
            (
                "statistics-manage-sources",
                L10nKey::StatisticsManageSources,
                source_status,
                ManagementSurface::Sources,
            ),
            (
                "statistics-manage-prices",
                L10nKey::StatisticsManagePrices,
                price_status,
                ManagementSurface::Prices,
            ),
        ] {
            let active = open_surface == Some(surface);
            cards = cards.child(
                Button::new(id)
                    .ghost()
                    .small()
                    .h_auto()
                    .flex_grow(1.)
                    .flex_shrink(1.)
                    .flex_basis(fs(288.))
                    .min_w_0()
                    .p(fs(12.))
                    .rounded_xl()
                    .border_1()
                    .border_color(if active {
                        cx.theme().primary
                    } else {
                        cx.theme().border
                    })
                    .accessibility_label(t(title))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap(fs(8.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(fs(2.))
                                    .text_left()
                                    .child(
                                        div()
                                            .text_size(fs(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tk.fg)
                                            .child(t(title)),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(12.))
                                            .text_color(tk.k5)
                                            .whitespace_normal()
                                            .child(status),
                                    ),
                            )
                            .child(div().text_color(tk.k5).child(if active {
                                "⌄"
                            } else {
                                "›"
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.page_statistics.management_open =
                            if this.page_statistics.management_open == Some(surface) {
                                None
                            } else {
                                Some(surface)
                            };
                        this.page_statistics.price_editing = false;
                        this.page_statistics.price_error = None;
                        cx.notify();
                    })),
            );
        }

        let mut container = v_flex().gap(fs(10.)).min_w_0().child(cards);

        if let Some(surface) = open_surface {
            let mut panel = v_flex()
                .w_full()
                .min_w_0()
                .p(fs(14.))
                .gap(fs(10.))
                .rounded(fs(10.))
                .border_1()
                .border_color(cx.theme().border)
                .bg(tk.k04);

            match surface {
                ManagementSurface::Sources => {
                    let host_id = self.page_statistics.selected_host;
                    let source_busy = self.page_statistics.source_busy;
                    if self.page_statistics.source_editing
                        && self.page_statistics.source_input.is_none()
                    {
                        let placeholder = t(L10nKey::StatisticsSourceSelector);
                        self.page_statistics.source_input =
                            Some(cx.new(|cx| InputState::new(window, cx).placeholder(placeholder)));
                    }

                    panel =
                        panel
                            .child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(fs(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(tk.fg)
                                            .child(t(L10nKey::StatisticsSourcesTitle)),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(fs(8.))
                                            .items_center()
                                            .child(
                                                kit::button(
                                                    "statistics-add-source",
                                                    t(L10nKey::StatisticsAddSource),
                                                    kit::BtnKind::Secondary,
                                                )
                                                .disabled(source_busy)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.page_statistics.source_editing =
                                                        !this.page_statistics.source_editing;
                                                    this.page_statistics.source_error = None;
                                                    this.page_statistics.source_status = None;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                Button::new("statistics-sources-close")
                                                    .ghost()
                                                    .xsmall()
                                                    .label("×")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.page_statistics.management_open = None;
                                                        this.page_statistics.source_editing = false;
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::StatisticsSourcesHelp)),
                            );

                    if self.page_statistics.source_editing
                        && let Some(input) = self.page_statistics.source_input.as_ref()
                    {
                        let cur_agent = self.page_statistics.source_agent;
                        let agent_items = ["omp", "pi", "kimi", "opencode", "hermes"]
                            .into_iter()
                            .map(|agent| {
                                let checked = cur_agent == agent;
                                let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                                    Rc::new(move |this, _, cx| {
                                        this.page_statistics.source_agent = agent;
                                        cx.notify();
                                    });
                                (SharedString::from(agent_label(agent)), checked, cb)
                            })
                            .collect();
                        let agent_picker = self.stats_dropdown(
                            "statistics-source-agent",
                            agent_label(cur_agent),
                            gpui_kit::Anchor::TopLeft,
                            agent_items,
                            cx,
                        );
                        panel =
                            panel.child(
                                v_flex()
                                    .p(fs(10.))
                                    .gap(fs(8.))
                                    .rounded(fs(6.))
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .bg(tk.page)
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(fs(8.))
                                            .child(agent_picker)
                                            .child(div().flex_1().min_w_0().child(
                                                kit::text_field(input, false, false, &tk, cx),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(11.5))
                                            .text_color(tk.k5)
                                            .child(t(L10nKey::StatisticsSourceSelector)),
                                    )
                                    .child(
                                        h_flex()
                                            .justify_end()
                                            .gap(fs(8.))
                                            .child(
                                                kit::button(
                                                    "statistics-source-cancel",
                                                    t(L10nKey::Cancel),
                                                    kit::BtnKind::Secondary,
                                                )
                                                .disabled(source_busy)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.page_statistics.source_editing = false;
                                                    this.page_statistics.source_error = None;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                kit::button(
                                                    "statistics-source-save",
                                                    t(L10nKey::StatisticsSaveSource),
                                                    kit::BtnKind::Primary,
                                                )
                                                .disabled(source_busy)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.save_custom_source(cx);
                                                })),
                                            ),
                                    ),
                            );
                    }

                    if let Some(status) = &self.page_statistics.source_status {
                        panel = panel.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(status.clone()),
                        );
                    }
                    if let Some(err) = &self.page_statistics.source_error {
                        panel = panel.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.danger)
                                .child(err.clone()),
                        );
                    }

                    let bindings = self
                        .page_statistics
                        .resolved_bindings
                        .get(&host_id)
                        .cloned()
                        .unwrap_or_default();
                    if !bindings.is_empty() {
                        for (ix, binding) in bindings.into_iter().enumerate() {
                            let check_binding = binding.clone();
                            let remove_binding = binding.clone();
                            panel = panel.child(
                                h_flex()
                                    .id(("statistics-binding-item", ix))
                                    .justify_between()
                                    .items_center()
                                    .gap(fs(8.))
                                    .py(fs(4.))
                                    .border_b_1()
                                    .border_color(tk.k06)
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(fs(2.))
                                            .child(
                                                div()
                                                    .text_size(fs(12.))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(tk.fg)
                                                    .child(format!(
                                                        "{} · {}",
                                                        agent_label(&binding.agent),
                                                        binding.scope
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .text_size(fs(11.5))
                                                    .text_color(tk.k5)
                                                    .truncate()
                                                    .child(binding.selector.clone()),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(fs(6.))
                                            .flex_none()
                                            .child(
                                                kit::button(
                                                    SharedString::from(format!(
                                                        "statistics-check-source-{ix}"
                                                    )),
                                                    t(L10nKey::StatisticsCheckSource),
                                                    kit::BtnKind::Secondary,
                                                )
                                                .disabled(source_busy)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.check_source_binding(
                                                        check_binding.clone(),
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                kit::button(
                                                    SharedString::from(format!(
                                                        "statistics-remove-source-{ix}"
                                                    )),
                                                    t(L10nKey::StatisticsRemoveSource),
                                                    kit::BtnKind::Danger,
                                                )
                                                .disabled(source_busy)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.remove_source_binding(
                                                        remove_binding.clone(),
                                                        cx,
                                                    );
                                                })),
                                            ),
                                    ),
                            );
                        }
                    } else if let Some(snap) = snap {
                        for (ix, source) in snap.sources().iter().enumerate() {
                            panel = panel.child(
                                div()
                                    .id(("statistics-source-item", ix))
                                    .text_size(fs(12.))
                                    .text_color(tk.k6)
                                    .child(format!(
                                        "{} · {} — {}",
                                        source.agent(),
                                        source.scope(),
                                        source.root().display()
                                    )),
                            );
                        }
                    }

                    let excluded =
                        excluded_bindings_for_host(&self.page_statistics.sources, host_id);
                    if !excluded.is_empty() {
                        for (ix, binding) in excluded.into_iter().enumerate() {
                            let restore_binding = binding.clone();
                            panel = panel.child(
                                h_flex()
                                    .id(("statistics-excluded-source-item", ix))
                                    .justify_between()
                                    .items_center()
                                    .gap(fs(8.))
                                    .py(fs(4.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(fs(11.5))
                                            .text_color(tk.k5)
                                            .truncate()
                                            .child(format!(
                                                "{} · {}",
                                                agent_label(&binding.agent),
                                                binding.selector
                                            )),
                                    )
                                    .child(
                                        kit::button(
                                            SharedString::from(format!(
                                                "statistics-restore-source-{ix}"
                                            )),
                                            t(L10nKey::Reset),
                                            kit::BtnKind::Secondary,
                                        )
                                        .disabled(source_busy)
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.restore_source_binding(
                                                    restore_binding.clone(),
                                                    cx,
                                                );
                                            }),
                                        ),
                                    ),
                            );
                        }
                    }

                    if let Some(snap) = snap {
                        if !snap.issues().is_empty() {
                            let issue_count = snap.issues().len();
                            panel = panel.child(
                                div()
                                    .pt(fs(4.))
                                    .text_size(fs(12.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.warn_text)
                                    .child(format!(
                                        "{} ({issue_count})",
                                        t(L10nKey::StatisticsPartial)
                                    )),
                            );
                            for (ix, issue) in snap.issues().iter().take(20).enumerate() {
                                panel = panel.child(
                                    div()
                                        .id(("statistics-issue-item", ix))
                                        .text_size(fs(11.5))
                                        .text_color(tk.warn_text)
                                        .child(format!(
                                            "{} — {}",
                                            issue.path().display(),
                                            issue_text(issue.reason())
                                        )),
                                );
                            }
                            if issue_count > 20 {
                                panel = panel.child(
                                    div()
                                        .text_size(fs(11.5))
                                        .text_color(tk.k5)
                                        .child(format!("… +{}", issue_count - 20)),
                                );
                            }
                        }
                        if self
                            .stats_agent_filter
                            .as_deref()
                            .is_none_or(|a| a == "hermes")
                        {
                            panel = panel.child(
                                div()
                                    .text_size(fs(11.5))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::StatisticsHermesLimits)),
                            );
                        }
                    }
                }
                ManagementSurface::Prices => {
                    let public_enabled = self.page_statistics.pricing.public_enabled;
                    let catalog_busy = self.page_statistics.catalog_busy;
                    let catalog_status = t_fmt(
                        L10nKey::StatisticsCatalogStatus,
                        &[
                            (
                                "checked",
                                &format_catalog_time(self.page_statistics.pricing.checked_at),
                            ),
                            (
                                "fetched",
                                &format_catalog_time(self.page_statistics.pricing.fetched_at),
                            ),
                            (
                                "count",
                                &self.page_statistics.pricing.catalog.len().to_string(),
                            ),
                        ],
                    );
                    let custom_prices = self.page_statistics.pricing.custom.clone();

                    if self.page_statistics.price_editing
                        && self.page_statistics.price_inputs.len() != 8
                    {
                        let placeholders = [
                            "Provider (e.g. openai)",
                            "Model (e.g. gpt-4o)",
                            "USD",
                            "Input / 1M",
                            "Output / 1M",
                            "Reasoning / 1M",
                            "Cache Read / 1M",
                            "Cache Write / 1M",
                        ];
                        self.page_statistics.price_inputs = placeholders
                            .iter()
                            .enumerate()
                            .map(|(ix, ph)| {
                                cx.new(|cx| {
                                    let mut inp = InputState::new(window, cx).placeholder(*ph);
                                    if ix == 2 {
                                        inp = inp.default_value("USD");
                                    }
                                    inp
                                })
                            })
                            .collect();
                    }

                    panel = panel
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .text_size(fs(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(tk.fg)
                                        .child(t(L10nKey::StatisticsPricesTitle)),
                                )
                                .child(
                                    h_flex()
                                        .gap(fs(8.))
                                        .items_center()
                                        .child(
                                            kit::button(
                                                "statistics-add-price",
                                                t(L10nKey::StatisticsAddPrice),
                                                kit::BtnKind::Secondary,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.page_statistics.price_editing =
                                                        !this.page_statistics.price_editing;
                                                    this.page_statistics.price_error = None;
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                        .child(
                                            Button::new("statistics-prices-close")
                                                .ghost()
                                                .xsmall()
                                                .label("×")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.page_statistics.management_open = None;
                                                    this.page_statistics.price_editing = false;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap(fs(12.))
                                .child(div().text_size(fs(12.)).text_color(tk.k6).child(t(
                                    if public_enabled {
                                        L10nKey::StatisticsCatalogEnabled
                                    } else {
                                        L10nKey::StatisticsCatalogDisabled
                                    },
                                )))
                                .child(ink_switch(
                                    "statistics-public-catalog-toggle",
                                    public_enabled,
                                    cx,
                                    {
                                        let entity = cx.entity().downgrade();
                                        move |_, cx| {
                                            let _ = entity.update(cx, |this, cx| {
                                                this.page_statistics.pricing.public_enabled =
                                                    !this.page_statistics.pricing.public_enabled;
                                                if let Err(err) = save_statistics_settings_to_disk(
                                                    &this.page_statistics.pricing,
                                                    &this.page_statistics.sources,
                                                ) {
                                                    this.page_statistics.price_error = Some(err);
                                                } else {
                                                    this.page_statistics.price_error = None;
                                                    this.apply_pricing_to_cached_snapshots();
                                                }
                                                cx.notify();
                                            });
                                        }
                                    },
                                )),
                        )
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .flex_wrap()
                                .gap(fs(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(fs(11.5))
                                        .text_color(tk.k5)
                                        .child(catalog_status),
                                )
                                .child(
                                    kit::button(
                                        "statistics-catalog-check",
                                        if catalog_busy {
                                            t(L10nKey::StatisticsLoading)
                                        } else {
                                            t(L10nKey::StatisticsCatalogCheck)
                                        },
                                        kit::BtnKind::Secondary,
                                    )
                                    .disabled(!public_enabled || catalog_busy)
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.fetch_stats_catalog(cx);
                                        },
                                    )),
                                ),
                        );

                    if self.page_statistics.price_editing
                        && self.page_statistics.price_inputs.len() == 8
                    {
                        let inputs = self.page_statistics.price_inputs.clone();
                        panel = panel.child(
                            v_flex()
                                .p(fs(10.))
                                .gap(fs(8.))
                                .rounded(fs(6.))
                                .border_1()
                                .border_color(cx.theme().border)
                                .bg(tk.page)
                                .child(
                                    h_flex()
                                        .gap(fs(6.))
                                        .child(div().flex_1().child(kit::text_field(
                                            &inputs[0], false, false, &tk, cx,
                                        )))
                                        .child(div().flex_1().child(kit::text_field(
                                            &inputs[1], false, false, &tk, cx,
                                        )))
                                        .child(div().w(fs(72.)).child(kit::text_field(
                                            &inputs[2], false, false, &tk, cx,
                                        ))),
                                )
                                .child(h_flex().gap(fs(6.)).children((3..8).map(|ix| {
                                    div().flex_1().child(kit::text_field(
                                        &inputs[ix],
                                        false,
                                        false,
                                        &tk,
                                        cx,
                                    ))
                                })))
                                .child(
                                    h_flex()
                                        .justify_end()
                                        .gap(fs(8.))
                                        .child(
                                            kit::button(
                                                "statistics-price-cancel",
                                                t(L10nKey::UsageCancel),
                                                kit::BtnKind::Secondary,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, _, cx| {
                                                    this.page_statistics.price_editing = false;
                                                    this.page_statistics.price_error = None;
                                                    cx.notify();
                                                }),
                                            ),
                                        )
                                        .child(
                                            kit::button(
                                                "statistics-price-save",
                                                t(L10nKey::UsageSave),
                                                kit::BtnKind::Primary,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let vals: Vec<String> = this
                                                    .page_statistics
                                                    .price_inputs
                                                    .iter()
                                                    .map(|i| i.read(cx).value().trim().to_string())
                                                    .collect();
                                                let parse_opt =
                                                    |s: &str| -> Result<Option<f64>, String> {
                                                        if s.is_empty() {
                                                            Ok(None)
                                                        } else {
                                                            s.parse::<f64>().map(Some).map_err(
                                                                |_| {
                                                                    "Invalid token price"
                                                                        .to_string()
                                                                },
                                                            )
                                                        }
                                                    };
                                                let parsed = (|| -> Result<UnitPrice, String> {
                                                    let mut price = UnitPrice::default();
                                                    price.provider = vals[0].clone();
                                                    price.model = vals[1].clone();
                                                    price.currency = vals[2].to_ascii_uppercase();
                                                    price.input = parse_opt(&vals[3])?;
                                                    price.output = parse_opt(&vals[4])?;
                                                    price.reasoning = parse_opt(&vals[5])?;
                                                    price.cache_read = parse_opt(&vals[6])?;
                                                    price.cache_write = parse_opt(&vals[7])?;
                                                    price.validate()?;
                                                    Ok(price)
                                                })(
                                                );
                                                match parsed {
                                                    Ok(price) => {
                                                        if let Err(err) = this
                                                            .page_statistics
                                                            .pricing
                                                            .upsert_custom(price)
                                                        {
                                                            this.page_statistics.price_error =
                                                                Some(err);
                                                        } else if let Err(err) =
                                                            save_statistics_settings_to_disk(
                                                                &this.page_statistics.pricing,
                                                                &this.page_statistics.sources,
                                                            )
                                                        {
                                                            this.page_statistics.price_error =
                                                                Some(err);
                                                        } else {
                                                            this.page_statistics.price_editing =
                                                                false;
                                                            this.page_statistics
                                                                .price_inputs
                                                                .clear();
                                                            this.page_statistics.price_error = None;
                                                            this.apply_pricing_to_cached_snapshots(
                                                            );
                                                        }
                                                    }
                                                    Err(err) => {
                                                        this.page_statistics.price_error =
                                                            Some(err);
                                                    }
                                                }
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        );
                    }

                    if let Some(err) = &self.page_statistics.price_error {
                        panel = panel.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.danger)
                                .child(err.clone()),
                        );
                    }

                    if custom_prices.is_empty() {
                        panel = panel.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(t(L10nKey::StatisticsEmpty)),
                        );
                    } else {
                        for (ix, price) in custom_prices.into_iter().enumerate() {
                            let prov = price.provider.clone();
                            let model = price.model.clone();
                            let curr = price.currency.clone();
                            let summary = format!(
                                "{} / {} ({}) · in {:?} · out {:?}",
                                price.provider,
                                price.model,
                                price.currency,
                                price.input,
                                price.output
                            );
                            panel = panel.child(
                                h_flex()
                                    .id(("statistics-custom-price", ix))
                                    .justify_between()
                                    .items_center()
                                    .gap(fs(8.))
                                    .text_size(fs(12.))
                                    .child(div().text_color(tk.fg).child(summary))
                                    .child(
                                        kit::button(
                                            SharedString::from(format!(
                                                "statistics-remove-price-{ix}"
                                            )),
                                            t(L10nKey::UsageRemove),
                                            kit::BtnKind::Danger,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.page_statistics
                                                    .pricing
                                                    .remove_custom(&prov, &model, &curr);
                                                let _ = save_statistics_settings_to_disk(
                                                    &this.page_statistics.pricing,
                                                    &this.page_statistics.sources,
                                                );
                                                this.apply_pricing_to_cached_snapshots();
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            );
                        }
                    }
                }
            }

            container = container.child(panel);
        }

        if let Some(error) = &self.page_statistics.pricing.last_error {
            container = container.child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.warn_text)
                    .child(error.clone()),
            );
        }

        container.into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_statistics(
        &mut self,
        _cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.ensure_stats_settings_loaded();

        let host_entries = HostRegistry::entries(cx);
        if !host_entries
            .iter()
            .any(|(id, _, _)| *id == self.page_statistics.selected_host)
        {
            self.page_statistics.selected_host = HostId::LOCAL;
        }
        self.ensure_selected_host_stats_loaded(cx);

        let tk = Tk::of(cx);
        let selected_host = self.page_statistics.selected_host;
        let is_loading = self.page_statistics.loading_host == Some(selected_host);
        let cur_period = self.stats_period;
        let cur_year = self.stats_year;
        let now_local = chrono::Local::now();

        if cur_period == Period::Custom && self.page_statistics.custom_start_input.is_none() {
            let today = now_local.format("%Y-%m-%d").to_string();
            self.page_statistics.custom_start_input =
                Some(cx.new(|cx| InputState::new(window, cx).default_value(today.clone())));
            self.page_statistics.custom_end_input =
                Some(cx.new(|cx| InputState::new(window, cx).default_value(today)));
        }

        let custom_arg = if cur_period == Period::Custom {
            self.page_statistics.custom_range
        } else {
            None
        };
        let window_range = DateWindow::calendar(cur_period, now_local, custom_arg)
            .unwrap_or_else(|_| DateWindow::all("Local"));
        let date_range = range_label(&window_range);

        let snap = self.page_statistics.snapshots.get(&selected_host).cloned();
        let totals = snap.as_ref().map(|s| s.aggregate(&window_range));
        let previous = snap
            .as_ref()
            .and_then(|s| window_range.previous().map(|prev| s.aggregate(prev)));
        let analysis = snap.as_ref().and_then(|s| {
            s.analyze(
                &window_range,
                now_local,
                self.stats_agent_filter.as_deref(),
                cur_year,
            )
            .ok()
        });

        let host_label = |id: HostId, alias: Option<&str>| -> SharedString {
            if id.is_local() {
                t(L10nKey::AppAgentHooksThisComputer).into()
            } else {
                alias
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Host {}", id.0))
                    .into()
            }
        };
        let current_machine_label = host_entries
            .iter()
            .find(|(id, _, _)| *id == selected_host)
            .map(|(id, alias, _)| host_label(*id, alias.as_deref()))
            .unwrap_or_else(|| t(L10nKey::AppAgentHooksThisComputer).into());
        let machine_items = host_entries
            .iter()
            .map(|(id, alias, _)| {
                let target_id = *id;
                let checked = target_id == selected_host;
                let label = host_label(target_id, alias.as_deref());
                let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                    Rc::new(move |this, _, cx| {
                        if this.page_statistics.selected_host != target_id {
                            this.page_statistics.selected_host = target_id;
                            this.page_statistics.common_page = 0;
                            this.page_statistics.agent_page = 0;
                            this.page_statistics.scan_error = None;
                            this.page_statistics.source_error = None;
                            this.page_statistics.source_status = None;
                            this.page_statistics.source_editing = false;
                            if !this.page_statistics.snapshots.contains_key(&target_id) {
                                this.start_stats_scan(cx);
                            }
                            cx.notify();
                        }
                    });
                (label, checked, cb)
            })
            .collect();
        let machine_menu = self.stats_dropdown(
            "statistics-machine",
            current_machine_label,
            gpui_kit::Anchor::TopLeft,
            machine_items,
            cx,
        );

        let selected_agent = self.stats_agent_filter.clone();
        let agent_entries = [
            (None, t(L10nKey::StatisticsAllAgents)),
            (Some("omp"), "omp"),
            (Some("pi"), "pi"),
            (Some("kimi"), "Kimi Code"),
            (Some("opencode"), "OpenCode"),
            (Some("hermes"), "Hermes"),
        ]
        .into_iter()
        .map(|(slug, label)| {
            let checked = selected_agent.as_deref() == slug;
            let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                Rc::new(move |this, _, cx| {
                    this.stats_agent_filter = slug.map(str::to_owned);
                    this.page_statistics.common_page = 0;
                    this.page_statistics.agent_page = 0;
                    cx.notify();
                });
            (SharedString::from(label), checked, cb)
        })
        .collect();
        let agent_menu = self.stats_dropdown(
            "statistics-agent",
            selected_agent
                .as_deref()
                .map(agent_label)
                .unwrap_or(t(L10nKey::StatisticsAllAgents)),
            gpui_kit::Anchor::TopLeft,
            agent_entries,
            cx,
        );

        let period_entries = [
            Period::Today,
            Period::LastSevenDays,
            Period::Week,
            Period::Month,
            Period::Year,
            Period::All,
            Period::Custom,
        ]
        .into_iter()
        .map(|p| {
            let checked = p == cur_period;
            let cb: Rc<dyn Fn(&mut Self, &mut Window, &mut Context<Self>)> =
                Rc::new(move |this, _, cx| {
                    this.stats_period = p;
                    this.page_statistics.date_error = None;
                    cx.notify();
                });
            (SharedString::from(t(period_key(p))), checked, cb)
        })
        .collect();
        let period_menu = self.stats_dropdown(
            "statistics-period",
            t(period_key(cur_period)),
            gpui_kit::Anchor::TopRight,
            period_entries,
            cx,
        );

        let toolbar = h_flex()
            .id("statistics-toolbar")
            .w_full()
            .min_w_0()
            .flex_wrap()
            .items_start()
            .gap(fs(8.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(fs(4.))
                    .child(
                        div()
                            .id("statistics-date-range")
                            .test_support()
                            .text_size(fs(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.fg)
                            .child(date_range),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(fs(4.))
                            .child(machine_menu)
                            .child(agent_menu),
                    ),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(fs(4.))
                    .child(period_menu)
                    .child(
                        Button::new("statistics-refresh")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .accessibility_label(t(L10nKey::StatisticsRefresh))
                            .disabled(is_loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let host_id = this.page_statistics.selected_host;
                                this.page_statistics.snapshots.remove(&host_id);
                                this.start_stats_scan(cx);
                                cx.notify();
                            })),
                    ),
            );

        let mut rows: Vec<AnyElement> = vec![toolbar.into_any_element()];

        if cur_period == Period::Custom
            && let (Some(start), Some(end)) = (
                self.page_statistics.custom_start_input.as_ref(),
                self.page_statistics.custom_end_input.as_ref(),
            )
        {
            rows.push(
                h_flex()
                    .gap(fs(8.))
                    .min_w_0()
                    .items_center()
                    .child(
                        Input::new(start)
                            .id("statistics-start-date")
                            .aria_label(t(L10nKey::StatisticsStartDate))
                            .small()
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        Input::new(end)
                            .id("statistics-end-date")
                            .aria_label(t(L10nKey::StatisticsEndDate))
                            .small()
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        Button::new("statistics-apply")
                            .label(t(L10nKey::StatisticsApply))
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let start_str = this
                                    .page_statistics
                                    .custom_start_input
                                    .as_ref()
                                    .map(|i| i.read(cx).value().trim().to_string())
                                    .unwrap_or_default();
                                let end_str = this
                                    .page_statistics
                                    .custom_end_input
                                    .as_ref()
                                    .map(|i| i.read(cx).value().trim().to_string())
                                    .unwrap_or_default();
                                match (
                                    chrono::NaiveDate::parse_from_str(&start_str, "%Y-%m-%d"),
                                    chrono::NaiveDate::parse_from_str(&end_str, "%Y-%m-%d"),
                                ) {
                                    (Ok(s), Ok(e)) if s <= e => {
                                        this.page_statistics.custom_range = Some((s, e));
                                        this.page_statistics.date_error = None;
                                    }
                                    _ => {
                                        this.page_statistics.date_error =
                                            Some(t(L10nKey::StatisticsInvalidDate).into());
                                    }
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }

        if is_loading {
            rows.push(
                h_flex()
                    .id("statistics-loading")
                    .test_support()
                    .role(gpui_kit::Role::Status)
                    .aria_label(t(L10nKey::StatisticsLoading))
                    .items_center()
                    .gap(fs(8.))
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(Spinner::new().small().color(tk.k5))
                    .child(t(L10nKey::StatisticsLoading))
                    .into_any_element(),
            );
        }

        if let Some(err) = &self.page_statistics.scan_error {
            rows.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.danger)
                    .child(err.clone())
                    .into_any_element(),
            );
        }

        if let Some(err) = &self.page_statistics.date_error {
            rows.push(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.danger)
                    .child(err.clone())
                    .into_any_element(),
            );
        }

        if let (Some(s), Some(tot)) = (snap.as_ref(), totals.as_ref()) {
            let time = chrono::DateTime::from_timestamp(s.updated(), 0)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| t(L10nKey::StatisticsUnknown).into());
            let observed = t_fmt(
                if tot.is_complete() {
                    L10nKey::StatisticsSnapshotTime
                } else {
                    L10nKey::StatisticsStaleSnapshot
                },
                &[("time", &time)],
            );
            rows.push(
                div()
                    .id("statistics-observed")
                    .test_support()
                    .role(gpui_kit::Role::Status)
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(observed)
                    .into_any_element(),
            );
        }

        rows.push(self.render_stats_tiles(
            totals.as_ref(),
            previous.as_ref(),
            analysis.as_ref(),
            window,
            cx,
        ));

        if let Some(s) = snap.as_ref() {
            let activity = self.render_stats_activity(s, analysis.as_ref(), cx);
            if let Some(an) = analysis.as_ref() {
                rows.push(
                    v_flex()
                        .min_w_0()
                        .gap(fs(12.))
                        .child(activity)
                        .when(!an.totals().is_complete(), |section| {
                            section.child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::StatisticsObservedValues)),
                            )
                        })
                        .child(
                            h_flex()
                                .items_stretch()
                                .flex_wrap()
                                .gap(fs(16.))
                                .child(self.render_stats_agents(an, window, cx))
                                .child(self.render_stats_common(an, window, cx)),
                        )
                        .into_any_element(),
                );
            } else {
                rows.push(activity);
            }
        }

        rows.push(self.render_stats_management(snap.as_ref(), window, cx));

        let scroll_handle = self.page_statistics.content_scroll.clone();
        let scroll = div()
            .id("statistics-content")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&scroll_handle)
            .child(v_flex().min_w_0().gap(fs(16.)).pb(fs(16.)).children(rows));

        v_flex()
            .id("statistics-page")
            .size_full()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "statistics-scrollbar",
                scroll,
                &scroll_handle,
            ))
            .into_any_element()
    }
}
