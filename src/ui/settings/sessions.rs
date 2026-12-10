//! 设置页「sessions」分组。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use chrono::Timelike as _;
use gpui_kit::component::checkbox::Checkbox;
use lyrel_foundation::core::agent_history::{self, PastSession};
use lyrel_foundation::core::cli_agent::CLIAgent;
use lyrel_foundation::host::{Host, HostId, SharedHost};
use lyrel_ui_base::host_registry::HostRegistry;
use lyrel_ui_base::i18n::t_fmt;

use super::*;

const DAY_SECS: u64 = 86_400;
const SIDE_W: f32 = 300.;
const ROW_H: f32 = 46.;
const AVATAR_SIZE: f32 = 18.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SessionsTab {
    #[default]
    Visible,
    Hidden,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum SessionActivity {
    #[default]
    Any,
    LastSevenDays,
    LastThirtyDays,
    OlderThanThirtyDays,
    Custom,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SelectAllState {
    All,
    Some,
    None,
}

#[derive(Clone)]
struct DeleteTargetItem {
    key: String,
    title: String,
    agent_name: &'static str,
    session_file: Option<PathBuf>,
}

#[derive(Clone)]
enum DeleteItemOutcome {
    Deleted,
    Skipped(String),
    Failed(String),
}

struct DeleteDoneSummary {
    deleted: usize,
    skipped: usize,
    failed: usize,
    outcomes: Vec<(String, DeleteItemOutcome)>,
}

enum BatchDeletePhase {
    Confirm,
    Executing,
    Done(DeleteDoneSummary),
}

struct BatchDeleteFlow {
    host_id: HostId,
    host_label: SharedString,
    host: SharedHost,
    items: Vec<DeleteTargetItem>,
    consent_irreversible: bool,
    consent_store: bool,
    phase: BatchDeletePhase,
}

impl BatchDeleteFlow {
    fn deletable_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.session_file.is_some())
            .count()
    }

    fn can_confirm(&self) -> bool {
        matches!(self.phase, BatchDeletePhase::Confirm)
            && self.deletable_count() > 0
            && self.consent_irreversible
            && self.consent_store
    }

    fn dismissable(&self) -> bool {
        !matches!(self.phase, BatchDeletePhase::Executing)
    }
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    initialized: bool,
    selected_host: HostId,
    generation: u64,
    sessions: Option<Vec<PastSession>>,
    loading: bool,
    scan_error: Option<String>,
    host_separator: char,
    tab: SessionsTab,
    agent: Option<CLIAgent>,
    activity: SessionActivity,
    start_input: Option<Entity<InputState>>,
    _start_sub: Option<Subscription>,
    end_input: Option<Entity<InputState>>,
    _end_sub: Option<Subscription>,
    directory: Option<PathBuf>,
    selected: BTreeSet<String>,
    detail: Option<String>,
    list_scroll: gpui_kit::ScrollHandle,
    side_scroll: gpui_kit::ScrollHandle,
    modal_scroll: gpui_kit::ScrollHandle,
    home: Option<PathBuf>,
    delete_flow: Option<BatchDeleteFlow>,
}

impl Default for State {
    fn default() -> Self {
        let home = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from);
        Self {
            initialized: false,
            selected_host: HostId::LOCAL,
            generation: 0,
            sessions: None,
            loading: false,
            scan_error: None,
            host_separator: std::path::MAIN_SEPARATOR,
            tab: SessionsTab::Visible,
            agent: None,
            activity: SessionActivity::Any,
            start_input: None,
            _start_sub: None,
            end_input: None,
            _end_sub: None,
            directory: None,
            selected: BTreeSet::new(),
            detail: None,
            list_scroll: gpui_kit::ScrollHandle::new(),
            side_scroll: gpui_kit::ScrollHandle::new(),
            modal_scroll: gpui_kit::ScrollHandle::new(),
            home,
            delete_flow: None,
        }
    }
}

fn host_display_label(id: HostId, alias: Option<&str>) -> SharedString {
    if id.is_local() {
        t(L10nKey::AppAgentHooksThisComputer).into()
    } else if let Some(name) = alias.filter(|s| !s.trim().is_empty()) {
        name.to_owned().into()
    } else {
        format!("{id:?}").into()
    }
}

fn resolve_host_home(host: &dyn Host) -> Option<PathBuf> {
    host.agent_environment()
        .ok()
        .and_then(|env| {
            let keys = if host.separator() == '\\' {
                ["USERPROFILE", "HOME"]
            } else {
                ["HOME", "USERPROFILE"]
            };
            keys.into_iter()
                .find_map(|key| env.get(key).filter(|v| !v.is_empty()).cloned())
        })
        .map(PathBuf::from)
        .or_else(|| {
            host.id().is_local().then(|| {
                std::env::var_os("USERPROFILE")
                    .or_else(|| std::env::var_os("HOME"))
                    .map(PathBuf::from)
            })?
        })
}

fn session_key(sess: &PastSession) -> String {
    format!("{}:{}", sess.agent.slug(), sess.id)
}

fn display_path(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home {
        if let Ok(rest) = path.strip_prefix(home) {
            let s = rest.to_string_lossy().replace('\\', "/");
            return if s.is_empty() {
                "~".to_string()
            } else {
                format!("~/{s}")
            };
        }
        let p_str = path.to_string_lossy();
        let h_str = home.to_string_lossy();
        if p_str.len() >= h_str.len() && p_str[..h_str.len()].eq_ignore_ascii_case(&h_str) {
            let rest = p_str[h_str.len()..].trim_start_matches(['\\', '/']);
            let s = rest.replace('\\', "/");
            return if s.is_empty() {
                "~".to_string()
            } else {
                format!("~/{s}")
            };
        }
    }
    path.to_string_lossy().replace('\\', "/")
}

fn directory_matches(cwd: &Path, target: &Path, host_separator: char) -> bool {
    agent_history::directory_matches_with(cwd, target, host_separator)
}

fn match_activity(
    updated: u64,
    activity: SessionActivity,
    custom: (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>),
    now: u64,
) -> bool {
    match activity {
        SessionActivity::Any => true,
        SessionActivity::LastSevenDays => now.saturating_sub(updated) <= 7 * DAY_SECS,
        SessionActivity::LastThirtyDays => now.saturating_sub(updated) <= 30 * DAY_SECS,
        SessionActivity::OlderThanThirtyDays => {
            updated > 0 && now.saturating_sub(updated) > 30 * DAY_SECS
        }
        SessionActivity::Custom => {
            let (start, end) = custom;
            let date = i64::try_from(updated)
                .ok()
                .filter(|s| *s > 0)
                .and_then(|s| chrono::DateTime::from_timestamp(s, 0))
                .map(|utc| utc.with_timezone(&chrono::Local).date_naive());
            date.is_some_and(|d| start.is_none_or(|s| d >= s) && end.is_none_or(|e| d <= e))
        }
    }
}

fn absolute_time(updated: u64) -> String {
    const EN_MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let Some(dt) = chrono::DateTime::from_timestamp(updated as i64, 0) else {
        return "—".into();
    };
    let local = dt.with_timezone(&chrono::Local);
    let (month0, day) = (local.month0() as usize, local.day());
    let (hour, minute) = (local.hour(), local.minute());
    if current_language_code() == "zh-CN" {
        format!("{}月{day}日 {hour:02}:{minute:02}", month0 + 1)
    } else {
        format!("{}, {day:02}, {hour:02}:{minute:02}", EN_MONTHS[month0])
    }
}

fn storage_label(sess: &PastSession, home: Option<&Path>) -> SharedString {
    if let Some(scope) = sess.scope.as_ref() {
        if let Some(file) = scope.session_file.as_ref() {
            return display_path(file, home).into();
        }
        if let Some(profile) = scope.profile.as_deref().filter(|p| *p != "default") {
            return profile.to_string().into();
        }
    }
    t(L10nKey::SessionsDefaultProfile).into()
}

fn agent_avatar(id: SharedString, agent: CLIAgent, size: f32, cx: &App) -> gpui_kit::AnyElement {
    let accent = agent.accent_rgb();
    let surface = cx.theme().background;
    div()
        .id(id)
        .flex_shrink_0()
        .size(fs(size))
        .rounded_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .bg(gpui_kit::rgb(accent))
        .when(presets::needs_edge(accent, surface), |d| {
            d.border_1().border_color(cx.theme().border)
        })
        .child(gpui_kit::img(agent.icon_path()).size(fs(size)).object_fit(
            if matches!(
                agent,
                CLIAgent::Kimi | CLIAgent::Hermes | CLIAgent::OpenCode
            ) {
                gpui_kit::ObjectFit::Cover
            } else {
                gpui_kit::ObjectFit::Contain
            },
        ))
        .into_any_element()
}

impl SettingsView {
    fn selected_sessions_host(&self, cx: &App) -> Option<(HostId, SharedString, SharedHost)> {
        let entries = HostRegistry::entries(cx);
        let wanted = self.page_sessions.selected_host;
        if let Some((id, alias, host)) = entries.iter().find(|(id, _, _)| *id == wanted) {
            return Some((*id, host_display_label(*id, alias.as_deref()), host.clone()));
        }
        entries
            .into_iter()
            .next()
            .map(|(id, alias, host)| (id, host_display_label(id, alias.as_deref()), host))
    }

    fn refresh_sessions_page(&mut self, cx: &mut Context<Self>) {
        self.page_sessions.generation += 1;
        let generation = self.page_sessions.generation;
        self.page_sessions.loading = true;
        self.page_sessions.scan_error = None;
        let Some((host_id, _, host)) = self.selected_sessions_host(cx) else {
            self.page_sessions.loading = false;
            self.page_sessions.sessions = Some(Vec::new());
            self.page_sessions.scan_error = Some(t(L10nKey::SkillsNoMachine).to_string());
            cx.notify();
            return;
        };
        self.page_sessions.selected_host = host_id;
        let separator = host.separator();
        self.page_sessions.host_separator = separator;
        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let home = resolve_host_home(&*host);
                    let sessions = if host.id().is_local() {
                        match agent_history::Roots::local() {
                            Ok(roots) => Ok(agent_history::scan(&roots, None)),
                            Err(_) => host.agent_sessions(None),
                        }
                    } else if !host.is_connected() {
                        Err(std::io::Error::new(
                            std::io::ErrorKind::NotConnected,
                            "selected host is disconnected",
                        ))
                    } else {
                        host.agent_sessions(None)
                    };
                    (home, separator, sessions)
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_sessions.generation != generation {
                    return;
                }
                let (home, sep, sessions_res) = result;
                this.page_sessions.loading = false;
                this.page_sessions.home = home;
                this.page_sessions.host_separator = sep;
                match sessions_res {
                    Ok(found) => {
                        let valid_keys: BTreeSet<String> = found.iter().map(session_key).collect();
                        this.page_sessions
                            .selected
                            .retain(|k| valid_keys.contains(k));
                        if this
                            .page_sessions
                            .detail
                            .as_ref()
                            .is_some_and(|k| !valid_keys.contains(k))
                        {
                            this.page_sessions.detail = None;
                        }
                        this.page_sessions.sessions = Some(found);
                        this.page_sessions.scan_error = None;
                    }
                    Err(err) => {
                        this.page_sessions.sessions = Some(Vec::new());
                        this.page_sessions.scan_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn select_sessions_host_page(&mut self, host_id: HostId, cx: &mut Context<Self>) {
        if self.page_sessions.selected_host == host_id {
            return;
        }
        if self
            .page_sessions
            .delete_flow
            .as_ref()
            .is_some_and(|f| !f.dismissable())
        {
            return;
        }
        self.page_sessions.selected_host = host_id;
        self.page_sessions.sessions = None;
        self.page_sessions.directory = None;
        self.page_sessions.selected.clear();
        self.page_sessions.detail = None;
        self.page_sessions.delete_flow = None;
        self.refresh_sessions_page(cx);
    }

    fn ensure_sessions_page_ready(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session_search_input.is_none() {
            let inp = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t(L10nKey::SessionsSearchPlaceholder))
            });
            let sub = cx.subscribe_in(&inp, window, |this, inp, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.session_search = inp.read(cx).value().to_string();
                    this.page_sessions.selected.clear();
                    cx.notify();
                }
            });
            self.session_search_input = Some(inp);
            self._session_search_sub = Some(sub);
        }
        if self.page_sessions.start_input.is_none() {
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            let start = cx.new(|cx| InputState::new(window, cx).default_value(today.clone()));
            let start_sub = cx.subscribe_in(&start, window, |this, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.page_sessions.selected.clear();
                    cx.notify();
                }
            });
            let end = cx.new(|cx| InputState::new(window, cx).default_value(today));
            let end_sub = cx.subscribe_in(&end, window, |this, _, ev, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.page_sessions.selected.clear();
                    cx.notify();
                }
            });
            self.page_sessions.start_input = Some(start);
            self.page_sessions._start_sub = Some(start_sub);
            self.page_sessions.end_input = Some(end);
            self.page_sessions._end_sub = Some(end_sub);
        }
        if !self.page_sessions.initialized {
            self.page_sessions.initialized = true;
            self.refresh_sessions_page(cx);
        }
    }

    fn open_batch_delete_modal(
        &mut self,
        selected_rows: Vec<(String, PastSession)>,
        cx: &mut Context<Self>,
    ) {
        let Some((host_id, host_label, host)) = self.selected_sessions_host(cx) else {
            return;
        };
        let items: Vec<DeleteTargetItem> = selected_rows
            .into_iter()
            .map(|(key, sess)| {
                let title = if sess.title.trim().is_empty() {
                    sess.id.clone()
                } else {
                    sess.title.clone()
                };
                let session_file = sess.scope.as_ref().and_then(|s| s.session_file.clone());
                DeleteTargetItem {
                    key,
                    title,
                    agent_name: sess.agent.display_name(),
                    session_file,
                }
            })
            .collect();
        if items.iter().all(|i| i.session_file.is_none()) {
            return;
        }
        self.page_sessions
            .modal_scroll
            .set_offset(gpui_kit::point(px(0.), px(0.)));
        self.page_sessions.delete_flow = Some(BatchDeleteFlow {
            host_id,
            host_label,
            host,
            items,
            consent_irreversible: false,
            consent_store: false,
            phase: BatchDeletePhase::Confirm,
        });
        cx.notify();
    }

    fn cancel_batch_delete_modal(&mut self, cx: &mut Context<Self>) {
        if self
            .page_sessions
            .delete_flow
            .as_ref()
            .is_some_and(|f| !f.dismissable())
        {
            return;
        }
        self.page_sessions.delete_flow = None;
        cx.notify();
    }

    fn confirm_batch_delete_modal(&mut self, cx: &mut Context<Self>) {
        let Some(flow) = self.page_sessions.delete_flow.as_mut() else {
            return;
        };
        if !flow.can_confirm() {
            return;
        }
        flow.phase = BatchDeletePhase::Executing;
        let host = flow.host.clone();
        let host_id = flow.host_id;
        let items = flow.items.clone();
        cx.spawn(async move |weak, cx| {
            let summary = cx
                .background_executor()
                .spawn(async move {
                    let mut deleted = 0usize;
                    let mut skipped = 0usize;
                    let mut failed = 0usize;
                    let mut outcomes = Vec::with_capacity(items.len());
                    for item in items {
                        match item.session_file {
                            None => {
                                skipped += 1;
                                outcomes.push((
                                    item.key,
                                    DeleteItemOutcome::Skipped(
                                        t(L10nKey::SessionsBlockerStoreUnconfirmed).to_string(),
                                    ),
                                ));
                            }
                            Some(path) => match host.remove(&path, false) {
                                Ok(()) => {
                                    deleted += 1;
                                    outcomes.push((item.key, DeleteItemOutcome::Deleted));
                                }
                                Err(err) => {
                                    failed += 1;
                                    outcomes.push((
                                        item.key,
                                        DeleteItemOutcome::Failed(err.to_string()),
                                    ));
                                }
                            },
                        }
                    }
                    DeleteDoneSummary {
                        deleted,
                        skipped,
                        failed,
                        outcomes,
                    }
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                let deleted_keys: BTreeSet<String> = summary
                    .outcomes
                    .iter()
                    .filter_map(|(k, o)| {
                        matches!(o, DeleteItemOutcome::Deleted).then_some(k.clone())
                    })
                    .collect();
                this.page_sessions
                    .selected
                    .retain(|k| !deleted_keys.contains(k));
                if this
                    .page_sessions
                    .detail
                    .as_ref()
                    .is_some_and(|k| deleted_keys.contains(k))
                {
                    this.page_sessions.detail = None;
                }
                if let Some(flow) = this.page_sessions.delete_flow.as_mut()
                    && flow.host_id == host_id
                {
                    flow.phase = BatchDeletePhase::Done(summary);
                }
                this.refresh_sessions_page(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_batch_delete_overlay(
        &self,
        tk: &Tk,
        home: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let flow = self.page_sessions.delete_flow.as_ref()?;
        let dismissable = flow.dismissable();
        let mono_family = Tk::mono(cx);

        let mut body = v_flex().w_full().min_h_0().gap(fs(10.));
        let mut footer = h_flex().w_full().items_center().gap(fs(8.));

        let render_item_list = |outcomes: Option<&[(String, DeleteItemOutcome)]>| {
            let mut list = v_flex().w_full().gap(fs(4.));
            for (ix, item) in flow.items.iter().enumerate() {
                let file_text = item
                    .session_file
                    .as_deref()
                    .map(|p| display_path(p, home))
                    .unwrap_or_else(|| t(L10nKey::SessionsBlockerStoreUnconfirmed).to_string());
                let status_badge = outcomes
                    .and_then(|list| list.iter().find(|(k, _)| k == &item.key))
                    .map(|(_, outcome)| match outcome {
                        DeleteItemOutcome::Deleted => {
                            (t(L10nKey::SkillsRemoved).to_string(), tk.ok)
                        }
                        DeleteItemOutcome::Skipped(reason) => (reason.clone(), tk.warn_text),
                        DeleteItemOutcome::Failed(err) => (err.clone(), tk.danger),
                    });
                let excluded = item.session_file.is_none();
                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!("sessions-delete-row-{ix}")))
                        .gap(fs(2.))
                        .p(fs(8.))
                        .rounded(fs(6.))
                        .border_1()
                        .border_color(tk.k08)
                        .bg(tk.k04)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(fs(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if excluded { tk.k45 } else { tk.fg })
                                        .child(item.title.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(fs(11.))
                                        .text_color(tk.k45)
                                        .child(item.agent_name),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(11.5))
                                .font_family(mono_family.clone())
                                .text_color(if excluded { tk.warn_text } else { tk.k5 })
                                .child(file_text),
                        )
                        .when_some(status_badge, |row, (label, color)| {
                            row.child(div().text_size(fs(11.5)).text_color(color).child(label))
                        }),
                );
            }
            list
        };

        match &flow.phase {
            BatchDeletePhase::Confirm => {
                let deletable = flow.deletable_count();
                let can_confirm = flow.can_confirm();
                body = body
                    .child(
                        div()
                            .text_size(fs(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.fg)
                            .child(format!(
                                "{} · {}",
                                t(L10nKey::SettingsHost),
                                flow.host_label
                            )),
                    )
                    .child(
                        div()
                            .id("sessions-delete-status")
                            .test_support()
                            .text_size(fs(12.))
                            .text_color(tk.warn_text)
                            .child(t(L10nKey::SessionsDeleteConfirmScope)),
                    )
                    .child(render_item_list(None))
                    .child(
                        v_flex()
                            .id("sessions-delete-consent")
                            .test_support()
                            .gap(fs(6.))
                            .pt(fs(4.))
                            .child(
                                h_flex()
                                    .id("sessions-delete-consent-0")
                                    .test_support()
                                    .items_center()
                                    .gap(fs(8.))
                                    .child(
                                        Checkbox::new("sessions-delete-consent-check-0")
                                            .checked(flow.consent_irreversible)
                                            .small()
                                            .on_click(cx.listener(|this, on, _, cx| {
                                                if let Some(f) =
                                                    this.page_sessions.delete_flow.as_mut()
                                                {
                                                    f.consent_irreversible = *on;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(fs(12.))
                                            .text_color(tk.fg)
                                            .child(t(L10nKey::SessionsDeleteConsentIrreversible)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .id("sessions-delete-consent-1")
                                    .test_support()
                                    .items_center()
                                    .gap(fs(8.))
                                    .child(
                                        Checkbox::new("sessions-delete-consent-check-1")
                                            .checked(flow.consent_store)
                                            .small()
                                            .on_click(cx.listener(|this, on, _, cx| {
                                                if let Some(f) =
                                                    this.page_sessions.delete_flow.as_mut()
                                                {
                                                    f.consent_store = *on;
                                                }
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(fs(12.))
                                            .text_color(tk.fg)
                                            .child(t(L10nKey::SessionsDeleteConsentStore)),
                                    ),
                            ),
                    );

                footer = footer
                    .child(
                        div()
                            .flex_1()
                            .text_size(fs(11.5))
                            .text_color(tk.k45)
                            .child(t_fmt(
                                L10nKey::SessionsDeleteSelectedFmt,
                                &[("count", &deletable.to_string())],
                            )),
                    )
                    .child(
                        kit::button(
                            "sessions-delete-cancel",
                            t(L10nKey::SessionsCancelSelection),
                            kit::BtnKind::Link,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.cancel_batch_delete_modal(cx);
                        })),
                    )
                    .child(
                        kit::button(
                            "sessions-delete-confirm",
                            t_fmt(
                                L10nKey::SessionsDeleteConfirmFmt,
                                &[("count", &deletable.to_string())],
                            ),
                            kit::BtnKind::Danger,
                        )
                        .disabled(!can_confirm)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_batch_delete_modal(cx);
                        })),
                    );
            }
            BatchDeletePhase::Executing => {
                body = body.child(
                    div()
                        .id("sessions-delete-status")
                        .test_support()
                        .text_size(fs(12.5))
                        .text_color(tk.k5)
                        .child(t(L10nKey::SessionsDeleteExecuting)),
                );
            }
            BatchDeletePhase::Done(summary) => {
                body = body
                    .child(
                        h_flex()
                            .id("sessions-delete-totals")
                            .test_support()
                            .items_center()
                            .gap(fs(6.))
                            .child(div().size(fs(6.)).rounded_full().bg(tk.fg))
                            .child(
                                div()
                                    .text_size(fs(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(tk.fg)
                                    .child(t_fmt(
                                        L10nKey::SessionsDeleteResultFmt,
                                        &[
                                            ("deleted", &summary.deleted.to_string()),
                                            ("skipped", &summary.skipped.to_string()),
                                            ("failed", &summary.failed.to_string()),
                                        ],
                                    )),
                            ),
                    )
                    .child(render_item_list(Some(&summary.outcomes)));
                footer = footer.child(div().flex_1()).child(
                    kit::button(
                        "sessions-delete-done",
                        t(L10nKey::SessionsDeleteDone),
                        kit::BtnKind::Primary,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page_sessions.delete_flow = None;
                        cx.notify();
                    })),
                );
            }
        }

        let card = v_flex()
            .id("sessions-delete-dialog")
            .test_support()
            .w(fs(560.))
            .max_w_full()
            .max_h(gpui_kit::relative(0.86))
            .rounded(fs(10.))
            .border_1()
            .border_color(tk.k15)
            .bg(tk.menu)
            .shadow(tk.popover())
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .px(fs(16.))
                    .py(fs(12.))
                    .border_b_1()
                    .border_color(tk.k08)
                    .child(
                        div()
                            .text_size(fs(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.fg)
                            .child(t(L10nKey::SessionsDeleteConfirmTitle)),
                    ),
            )
            .child(
                div().flex_1().min_h_0().w_full().overflow_hidden().child(
                    lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                        "sessions-delete-scrollbar",
                        div()
                            .id("sessions-delete-body")
                            .test_support()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.page_sessions.modal_scroll)
                            .child(div().p(fs(16.)).min_w_0().child(body)),
                        &self.page_sessions.modal_scroll,
                    ),
                ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .px(fs(16.))
                    .py(fs(10.))
                    .border_t_1()
                    .border_color(tk.k08)
                    .child(footer),
            );

        Some(
            div()
                .id("sessions-delete-overlay")
                .test_support()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(fs(16.))
                .bg(gpui_kit::black().opacity(if tk.dark { 0.55 } else { 0.35 }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if dismissable {
                            this.cancel_batch_delete_modal(cx);
                        }
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn sessions_dropdown(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        leading: Option<gpui_kit::AnyElement>,
        items: Vec<DropdownItem>,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tk = Tk::of(cx);
        let open = self.open_menu.as_deref() == Some(id);
        let trigger = kit::select_trigger(id, label, leading, open, &tk).on_click(cx.listener(
            move |this, _, _, cx| {
                this.open_menu = if this.open_menu.as_deref() == Some(id) {
                    None
                } else {
                    Some(SharedString::from(id))
                };
                cx.notify();
            },
        ));
        let panel = open.then(|| {
            let mut menu = kit::menu_panel(&tk)
                .id(SharedString::from(format!("{id}-menu")))
                .min_w(fs(kit::CONTROL_W))
                .max_h(fs(320.))
                .overflow_y_scroll();
            for (ix, item) in items.iter().enumerate() {
                let pick = item.on_pick.clone();
                menu = menu.child(
                    kit::menu_row(SharedString::from(format!("{id}-item-{ix}")), false, &tk)
                        .aria_label(item.label.clone())
                        .child(kit::check_mark(item.checked, &tk))
                        .child(item.label.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_menu = None;
                            pick(window, cx);
                            cx.notify();
                        })),
                );
            }
            kit::popover_below(true, 4., menu)
        });
        div()
            .relative()
            .child(trigger)
            .children(panel)
            .into_any_element()
    }

    fn sessions_custom_dates(
        &self,
        cx: &App,
    ) -> (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>) {
        let parse = |inp: &Option<Entity<InputState>>| {
            inp.as_ref().and_then(|i| {
                chrono::NaiveDate::parse_from_str(i.read(cx).value().trim(), "%Y-%m-%d").ok()
            })
        };
        (
            parse(&self.page_sessions.start_input),
            parse(&self.page_sessions.end_input),
        )
    }

    #[inline(never)]
    pub(super) fn render_sec_sessions(
        &mut self,
        cfg: &lyrel_foundation::core::config::Config,
        defaults: &lyrel_foundation::core::config::Config,
        query_lower: &str,
        only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.ensure_sessions_page_ready(window, cx);
        let tk = Tk::of(cx);
        let entity_weak = cx.entity().downgrade();
        let is_zh = current_language_code() == "zh-CN";

        let toggle_cfg =
            |id: &'static str, checked: bool, mutate: fn(&mut Config, bool), cx: &App| {
                let weak = entity_weak.clone();
                ink_switch(id, checked, cx, move |window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.mutate_config(window, cx, |c| mutate(c, !checked));
                    });
                })
            };

        // Next-only settings rows (preserved, respecting search / only_modified).
        let restore_title = if is_zh {
            "恢复智能体会话"
        } else {
            "Restore agent sessions"
        };
        let restore_desc = if is_zh {
            "恢复工作区时自动续接兼容的智能体会话"
        } else {
            "Automatically resume compatible agent sessions when restoring workspaces"
        };
        let per_pane_title = if is_zh {
            "按窗格保留命令历史"
        } else {
            "Per-pane command history"
        };
        let per_pane_desc = if is_zh {
            "为每个终端窗格独立维护 Shell 命令历史"
        } else {
            "Keep an independent shell command history for each terminal pane"
        };

        let show_pref = |title: &str, desc: &str, modified: bool| {
            (!only_modified || modified)
                && (query_lower.is_empty()
                    || title.to_lowercase().contains(query_lower)
                    || desc.to_lowercase().contains(query_lower))
        };
        let mut pref_rows: Vec<gpui_kit::AnyElement> = Vec::new();
        if show_pref(
            restore_title,
            restore_desc,
            cfg.restore_agent_sessions != defaults.restore_agent_sessions,
        ) {
            pref_rows.push(pref_row(
                restore_title,
                restore_desc,
                toggle_cfg(
                    "sess-restore-agent",
                    cfg.restore_agent_sessions,
                    |c, v| c.restore_agent_sessions = v,
                    cx,
                ),
                cx,
            ));
        }
        if show_pref(
            per_pane_title,
            per_pane_desc,
            cfg.per_pane_history != defaults.per_pane_history,
        ) {
            pref_rows.push(pref_row(
                per_pane_title,
                per_pane_desc,
                toggle_cfg(
                    "sess-per-pane",
                    cfg.per_pane_history,
                    |c, v| c.per_pane_history = v,
                    cx,
                ),
                cx,
            ));
        }

        let now = crate::ui::home::now_secs();
        let home = self.page_sessions.home.clone();
        let host_sep = self.page_sessions.host_separator;
        let all_sessions = self.page_sessions.sessions.as_deref().unwrap_or(&[]);

        // Collect unique directories for the directory filter dropdown.
        let mut unique_dirs: Vec<PathBuf> =
            all_sessions.iter().filter_map(|s| s.cwd.clone()).collect();
        unique_dirs.sort();
        unique_dirs.dedup();

        let sess_q = if !self.session_search.trim().is_empty() {
            self.session_search.trim().to_lowercase()
        } else {
            query_lower.to_owned()
        };
        let custom_dates = self.sessions_custom_dates(cx);
        let tab = self.page_sessions.tab;
        let filter_agent = self.page_sessions.agent;
        let filter_activity = self.page_sessions.activity;
        let filter_dir = self.page_sessions.directory.clone();

        let filtered: Vec<(String, PastSession)> = all_sessions
            .iter()
            .filter_map(|s| {
                let key = session_key(s);
                let is_hidden = cfg.hidden_agent_sessions.contains(&key);
                let tab_ok = match tab {
                    SessionsTab::Visible => !is_hidden,
                    SessionsTab::Hidden => is_hidden,
                };
                if !tab_ok {
                    return None;
                }
                if filter_agent.is_some_and(|wanted| s.agent != wanted) {
                    return None;
                }
                if let Some(dir) = filter_dir.as_deref()
                    && !s
                        .cwd
                        .as_deref()
                        .is_some_and(|cwd| directory_matches(cwd, dir, host_sep))
                {
                    return None;
                }
                if !match_activity(s.updated, filter_activity, custom_dates, now) {
                    return None;
                }
                if !sess_q.is_empty()
                    && !s.title.to_lowercase().contains(&sess_q)
                    && !s.id.to_lowercase().contains(&sess_q)
                    && !s.agent.display_name().to_lowercase().contains(&sess_q)
                {
                    return None;
                }
                Some((key, s.clone()))
            })
            .collect();

        // Top filter toolbar (aligned with main).
        let lead = |key: L10nKey| {
            Some(
                div()
                    .text_size(fs(12.5))
                    .text_color(tk.k45)
                    .child(t(key))
                    .into_any_element(),
            )
        };

        let host_entries: Vec<(HostId, SharedString)> = HostRegistry::entries(cx)
            .into_iter()
            .map(|(id, alias, _)| (id, host_display_label(id, alias.as_deref())))
            .collect();
        let current_host_id = self.page_sessions.selected_host;
        let current_host_label: SharedString = host_entries
            .iter()
            .find(|(id, _)| *id == current_host_id)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| t(L10nKey::AppAgentHooksThisComputer).into());
        let host_items: Vec<DropdownItem> = host_entries
            .into_iter()
            .map(|(id, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(label, id == current_host_id, move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.select_sessions_host_page(id, cx);
                    });
                })
            })
            .collect();
        let host_menu = self.sessions_dropdown(
            "sessions-machine",
            current_host_label,
            lead(L10nKey::SettingsHost),
            host_items,
            cx,
        );

        let agent_label = filter_agent
            .map(|a| a.display_name())
            .unwrap_or_else(|| t(L10nKey::SessionsAllAgents));
        let agent_items: Vec<DropdownItem> = std::iter::once((None, t(L10nKey::SessionsAllAgents)))
            .chain(
                CLIAgent::ALL
                    .into_iter()
                    .map(|a| (Some(a), a.display_name())),
            )
            .map(|(agent, label)| {
                let weak = entity_weak.clone();
                DropdownItem::new(label, filter_agent == agent, move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.page_sessions.agent = agent;
                        this.page_sessions.selected.clear();
                        cx.notify();
                    });
                })
            })
            .collect();
        let agent_menu =
            self.sessions_dropdown("sessions-agent", agent_label, None, agent_items, cx);

        let activity_key = match filter_activity {
            SessionActivity::Any => L10nKey::SessionsActivityAny,
            SessionActivity::LastSevenDays => L10nKey::SessionsActivityLastSevenDays,
            SessionActivity::LastThirtyDays => L10nKey::SessionsActivityLastThirtyDays,
            SessionActivity::OlderThanThirtyDays => L10nKey::SessionsActivityOlderThirtyDays,
            SessionActivity::Custom => L10nKey::SessionsActivityCustom,
        };
        let activity_items: Vec<DropdownItem> = [
            (SessionActivity::Any, L10nKey::SessionsActivityAny),
            (
                SessionActivity::LastSevenDays,
                L10nKey::SessionsActivityLastSevenDays,
            ),
            (
                SessionActivity::LastThirtyDays,
                L10nKey::SessionsActivityLastThirtyDays,
            ),
            (
                SessionActivity::OlderThanThirtyDays,
                L10nKey::SessionsActivityOlderThirtyDays,
            ),
            (SessionActivity::Custom, L10nKey::SessionsActivityCustom),
        ]
        .into_iter()
        .map(|(act, key)| {
            let weak = entity_weak.clone();
            DropdownItem::new(t(key), filter_activity == act, move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.page_sessions.activity = act;
                    this.page_sessions.selected.clear();
                    cx.notify();
                });
            })
        })
        .collect();
        let activity_menu = self.sessions_dropdown(
            "sessions-activity",
            t(activity_key),
            lead(L10nKey::SessionsActivityLead),
            activity_items,
            cx,
        );

        let dir_label: SharedString = filter_dir
            .as_ref()
            .map(|d| display_path(d, home.as_deref()).into())
            .unwrap_or_else(|| t(L10nKey::SessionsAllDirectories).into());
        let mut dir_items: Vec<DropdownItem> = vec![{
            let weak = entity_weak.clone();
            DropdownItem::new(
                t(L10nKey::SessionsAllDirectories),
                filter_dir.is_none(),
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.page_sessions.directory = None;
                        this.page_sessions.selected.clear();
                        cx.notify();
                    });
                },
            )
        }];
        for dir in unique_dirs.iter().take(40) {
            let dir_cloned = dir.clone();
            let weak = entity_weak.clone();
            let checked = filter_dir.as_ref() == Some(dir);
            dir_items.push(DropdownItem::new(
                display_path(dir, home.as_deref()),
                checked,
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.page_sessions.directory = Some(dir_cloned.clone());
                        this.page_sessions.selected.clear();
                        cx.notify();
                    });
                },
            ));
        }
        let directory_menu = self.sessions_dropdown(
            "sessions-directory",
            dir_label,
            lead(L10nKey::SessionsDirectoryLead),
            dir_items,
            cx,
        );

        let toolbar = h_flex()
            .id("sessions-toolbar")
            .test_support()
            .w_full()
            .flex_none()
            .items_center()
            .flex_wrap()
            .gap(fs(8.))
            .children(self.session_search_input.as_ref().map(|inp| {
                div()
                    .flex_1()
                    .min_w(fs(120.))
                    .child(kit::search_field(inp, &tk))
            }))
            .child(host_menu)
            .child(agent_menu)
            .child(activity_menu)
            .child(directory_menu)
            .child(
                kit::button(
                    "settings-sess-refresh",
                    t(L10nKey::SkillsRefresh),
                    kit::BtnKind::Secondary,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.page_sessions.selected.clear();
                    this.refresh_sessions_page(cx);
                })),
            );

        let custom_range = (filter_activity == SessionActivity::Custom).then(|| {
            h_flex()
                .id("sessions-custom-range")
                .test_support()
                .flex_none()
                .items_center()
                .gap(fs(8.))
                .children(self.page_sessions.start_input.as_ref().map(|inp| {
                    Input::new(inp)
                        .id("sessions-start-date")
                        .aria_label(t(L10nKey::StatisticsStartDate))
                        .small()
                }))
                .children(self.page_sessions.end_input.as_ref().map(|inp| {
                    Input::new(inp)
                        .id("sessions-end-date")
                        .aria_label(t(L10nKey::StatisticsEndDate))
                        .small()
                }))
        });

        let scan_err = self.page_sessions.scan_error.clone().map(|err| {
            div()
                .flex_none()
                .text_size(fs(12.))
                .text_color(tk.danger)
                .child(err)
        });

        // Left column: tabs + count, select-all checkbox, session rows.
        let mut tab_head = h_flex().flex_none().items_center().gap(fs(8.));
        for (t_kind, key) in [
            (SessionsTab::Visible, L10nKey::SettingsNavSessions),
            (SessionsTab::Hidden, L10nKey::SessionsTabHidden),
        ] {
            let active = tab == t_kind;
            tab_head = tab_head.child(
                div()
                    .id(SharedString::from(format!(
                        "sessions-tab-{}",
                        match t_kind {
                            SessionsTab::Visible => "visible",
                            SessionsTab::Hidden => "hidden",
                        }
                    )))
                    .test_support()
                    .cursor_pointer()
                    .text_size(fs(13.))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { tk.fg } else { tk.k45 })
                    .hover(move |s| s.text_color(tk.fg))
                    .child(t(key))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.page_sessions.tab != t_kind {
                            this.page_sessions.tab = t_kind;
                            this.page_sessions.selected.clear();
                            cx.notify();
                        }
                    })),
            );
        }
        tab_head = tab_head.child(
            div()
                .flex_1()
                .text_size(fs(12.))
                .text_color(tk.k45)
                .text_right()
                .child(t_fmt(
                    L10nKey::SessionsCountFmt,
                    &[("count", &filtered.len().to_string())],
                )),
        );

        let checked_count = filtered
            .iter()
            .filter(|(k, _)| self.page_sessions.selected.contains(k))
            .count();
        let all_state = if filtered.is_empty() || checked_count == 0 {
            SelectAllState::None
        } else if checked_count == filtered.len() {
            SelectAllState::All
        } else {
            SelectAllState::Some
        };
        let all_keys: Vec<String> = filtered.iter().map(|(k, _)| k.clone()).collect();
        let select_all = h_flex()
            .id("sessions-select-all")
            .test_support()
            .flex_none()
            .h(fs(28.))
            .items_center()
            .gap(fs(6.))
            .child(
                Checkbox::new("sessions-select-all-check")
                    .checked(all_state == SelectAllState::All)
                    .indeterminate(all_state == SelectAllState::Some)
                    .small()
                    .on_click(cx.listener(move |this, checked, _, cx| {
                        this.page_sessions.selected.clear();
                        if *checked {
                            this.page_sessions.selected.extend(all_keys.iter().cloned());
                        }
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k45)
                    .child(t(L10nKey::SessionsSelectAll)),
            );

        let list_body: gpui_kit::AnyElement = if filtered.is_empty() {
            div()
                .w_full()
                .py(fs(24.))
                .text_size(fs(12.5))
                .text_color(tk.k45)
                .child(if self.page_sessions.loading {
                    t(L10nKey::SessionsScanning)
                } else {
                    match tab {
                        SessionsTab::Visible => t(L10nKey::SessionsEmpty),
                        SessionsTab::Hidden => t(L10nKey::SessionsEmptyHidden),
                    }
                })
                .into_any_element()
        } else {
            let mut list = v_flex().w_full().min_h_0().gap(fs(2.));
            for (ix, (key, sess)) in filtered.iter().enumerate() {
                let checked = self.page_sessions.selected.contains(key);
                let detailed = self.page_sessions.detail.as_deref() == Some(key.as_str());
                let title = if sess.title.trim().is_empty() {
                    sess.id.clone()
                } else {
                    sess.title.clone()
                };
                let dir_text = sess
                    .cwd
                    .as_deref()
                    .map(|d| display_path(d, home.as_deref()))
                    .unwrap_or_else(|| "—".into());
                let subtitle = format!("{} · {dir_text}", sess.agent.display_name());
                let check_key = key.clone();
                let detail_key = key.clone();

                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("sessions-row-{ix}")))
                        .test_support()
                        .w_full()
                        .h(fs(ROW_H))
                        .px(fs(6.))
                        .gap(fs(8.))
                        .items_center()
                        .rounded(fs(6.))
                        .when(detailed, |r| r.bg(tk.k05))
                        .hover(move |s| s.bg(tk.k04))
                        .child(
                            Checkbox::new(SharedString::from(format!("sessions-check-{ix}")))
                                .checked(checked)
                                .small()
                                .on_click(cx.listener(move |this, on, _, cx| {
                                    if *on {
                                        this.page_sessions.selected.insert(check_key.clone());
                                    } else {
                                        this.page_sessions.selected.remove(&check_key);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(agent_avatar(
                            SharedString::from(format!("sessions-avatar-{ix}")),
                            sess.agent,
                            AVATAR_SIZE,
                            cx,
                        ))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(fs(1.))
                                .child(
                                    div()
                                        .id(SharedString::from(format!("sessions-title-{ix}")))
                                        .test_support()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(12.5))
                                        .font_weight(if detailed {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(tk.fg)
                                        .cursor_pointer()
                                        .child(title)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.page_sessions.detail = Some(detail_key.clone());
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(11.))
                                        .text_color(tk.k45)
                                        .child(subtitle),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(11.))
                                .text_color(tk.k45)
                                .child(crate::ui::home::relative_time(now, sess.updated)),
                        ),
                );
            }
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                    "sessions-list-scrollbar",
                    div()
                        .id("sessions-rows")
                        .test_support()
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.page_sessions.list_scroll)
                        .child(list),
                    &self.page_sessions.list_scroll,
                ))
                .into_any_element()
        };

        let left_col = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap(fs(4.))
            .child(tab_head)
            .child(select_all)
            .child(list_body);

        // Right column: batch selection panel, single detail panel, or empty hint.
        let selected_rows: Vec<(String, PastSession)> = filtered
            .iter()
            .filter(|(k, _)| self.page_sessions.selected.contains(k))
            .cloned()
            .collect();

        let side_content: gpui_kit::AnyElement = if !selected_rows.is_empty() {
            let deletable = selected_rows
                .iter()
                .filter(|(_, s)| {
                    s.scope
                        .as_ref()
                        .and_then(|sc| sc.session_file.as_ref())
                        .is_some()
                })
                .count();
            let blocked = selected_rows.len().saturating_sub(deletable);

            let mut list = v_flex().gap(fs(4.));
            for (ix, (_, sess)) in selected_rows.iter().enumerate() {
                let title = if sess.title.trim().is_empty() {
                    sess.id.clone()
                } else {
                    sess.title.clone()
                };
                let has_file = sess
                    .scope
                    .as_ref()
                    .and_then(|sc| sc.session_file.as_ref())
                    .is_some();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("sessions-selected-{ix}")))
                        .test_support()
                        .items_center()
                        .gap(fs(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(fs(12.))
                                .text_color(tk.fg)
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(fs(11.))
                                .text_color(if has_file { tk.k45 } else { tk.warn_text })
                                .child(if has_file {
                                    sess.agent.display_name()
                                } else {
                                    t(L10nKey::SessionsBlockerStoreUnconfirmed)
                                }),
                        ),
                );
            }
            let hide_keys: Vec<String> = selected_rows.iter().map(|(k, _)| k.clone()).collect();
            let hiding = tab == SessionsTab::Visible;
            let hide_label = if hiding {
                t(L10nKey::SessionsHide)
            } else {
                t(L10nKey::SessionsUnhide)
            };
            let delete_rows = selected_rows.clone();
            let busy = self.page_sessions.delete_flow.is_some();
            v_flex()
                .id("sessions-selection")
                .test_support()
                .w_full()
                .min_h_0()
                .gap(fs(10.))
                .child(
                    h_flex()
                        .items_center()
                        .gap(fs(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(fs(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(tk.fg)
                                .child(t_fmt(
                                    L10nKey::SessionsSelectedCountFmt,
                                    &[("count", &selected_rows.len().to_string())],
                                )),
                        )
                        .child(
                            kit::button(
                                "sessions-cancel-selection",
                                t(L10nKey::SessionsCancelSelection),
                                kit::BtnKind::Link,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page_sessions.selected.clear();
                                cx.notify();
                            })),
                        ),
                )
                .when(blocked > 0, |panel| {
                    panel.child(
                        h_flex()
                            .id("sessions-blocked-note")
                            .test_support()
                            .items_center()
                            .gap(fs(6.))
                            .child(div().size(fs(6.)).rounded_full().bg(tk.warn))
                            .child(div().text_size(fs(11.5)).text_color(tk.warn_text).child(
                                t_fmt(
                                    L10nKey::SessionsBlockedCountFmt,
                                    &[("count", &blocked.to_string())],
                                ),
                            )),
                    )
                })
                .child(list)
                .child(
                    h_flex()
                        .pt(fs(4.))
                        .flex_wrap()
                        .gap(fs(8.))
                        .child(
                            kit::button(
                                "sessions-hide-selected",
                                hide_label,
                                kit::BtnKind::Primary,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let keys = hide_keys.clone();
                                    this.mutate_config(window, cx, |c| {
                                        for k in keys {
                                            if hiding {
                                                c.hidden_agent_sessions.insert(k);
                                            } else {
                                                c.hidden_agent_sessions.remove(&k);
                                            }
                                        }
                                    });
                                    this.page_sessions.selected.clear();
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            kit::button(
                                "sessions-delete-selected",
                                t_fmt(
                                    L10nKey::SessionsDeleteSelectedFmt,
                                    &[("count", &deletable.to_string())],
                                ),
                                kit::BtnKind::Danger,
                            )
                            .disabled(deletable == 0 || busy)
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.open_batch_delete_modal(delete_rows.clone(), cx);
                                },
                            )),
                        ),
                )
                .into_any_element()
        } else if let Some((key, sess)) = self
            .page_sessions
            .detail
            .as_deref()
            .and_then(|dk| filtered.iter().find(|(k, _)| k == dk))
        {
            let title = if sess.title.trim().is_empty() {
                sess.id.clone()
            } else {
                sess.title.clone()
            };
            let hidden = cfg.hidden_agent_sessions.contains(key);
            let dir_raw = sess
                .cwd
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            let dir_disp = sess
                .cwd
                .as_deref()
                .map(|d| display_path(d, home.as_deref()))
                .unwrap_or_else(|| "—".into());
            let dir_copy = dir_raw.clone();
            let sid = sess.id.clone();
            let sid_copy = sess.id.clone();
            let del_path = sess.scope.as_ref().and_then(|s| s.session_file.clone());
            let branch = sess.branch.clone().unwrap_or_default();
            let mono_family = Tk::mono(cx);

            let field = |label: SharedString, value: SharedString, mono: bool| {
                h_flex()
                    .items_center()
                    .gap(fs(8.))
                    .child(
                        div()
                            .w(fs(64.))
                            .flex_none()
                            .text_size(fs(11.5))
                            .text_color(tk.k45)
                            .child(label),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(fs(12.))
                            .text_color(tk.fg)
                            .when(mono, |d| d.font_family(mono_family.clone()))
                            .child(value),
                    )
            };

            let hide_key = key.clone();
            let hide_btn = kit::button(
                "sessions-hide",
                if hidden {
                    t(L10nKey::SessionsUnhide)
                } else {
                    t(L10nKey::SessionsHide)
                },
                if hidden {
                    kit::BtnKind::Secondary
                } else {
                    kit::BtnKind::Primary
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                let k = hide_key.clone();
                this.mutate_config(window, cx, |c| {
                    if hidden {
                        c.hidden_agent_sessions.remove(&k);
                    } else {
                        c.hidden_agent_sessions.insert(k);
                    }
                });
                cx.notify();
            }));

            v_flex()
                .id("sessions-detail")
                .test_support()
                .w_full()
                .min_h_0()
                .gap(fs(12.))
                .child(
                    div()
                        .text_size(fs(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tk.fg)
                        .child(title),
                )
                .child(
                    v_flex()
                        .gap(fs(8.))
                        .child(field(
                            t(L10nKey::SessionsDetailAgent).into(),
                            sess.agent.display_name().into(),
                            false,
                        ))
                        .when(!branch.is_empty(), |col| {
                            col.child(field(
                                if is_zh { "分支" } else { "Branch" }.into(),
                                branch.clone().into(),
                                true,
                            ))
                        })
                        .child(
                            h_flex()
                                .items_center()
                                .gap(fs(8.))
                                .child(
                                    div()
                                        .w(fs(64.))
                                        .flex_none()
                                        .text_size(fs(11.5))
                                        .text_color(tk.k45)
                                        .child(t(L10nKey::SessionsDetailDirectory)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(12.))
                                        .text_color(tk.fg)
                                        .font_family(mono_family.clone())
                                        .child(dir_disp),
                                )
                                .when(!dir_copy.is_empty(), |r| {
                                    r.child(
                                        kit::button(
                                            "sessions-copy-dir",
                                            if is_zh { "复制" } else { "Copy" },
                                            kit::BtnKind::Link,
                                        )
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    dir_copy.clone(),
                                                ));
                                            },
                                        ),
                                    )
                                }),
                        )
                        .child(field(
                            t(L10nKey::SessionsDetailLastActive).into(),
                            absolute_time(sess.updated).into(),
                            false,
                        ))
                        .child(field(
                            t(L10nKey::SessionsDetailStorage).into(),
                            storage_label(sess, home.as_deref()),
                            true,
                        ))
                        .child(
                            h_flex()
                                .items_center()
                                .gap(fs(8.))
                                .child(
                                    div()
                                        .w(fs(64.))
                                        .flex_none()
                                        .text_size(fs(11.5))
                                        .text_color(tk.k45)
                                        .child(t(L10nKey::SessionsDetailSessionId)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(fs(12.))
                                        .text_color(tk.fg)
                                        .font_family(mono_family.clone())
                                        .child(sid),
                                )
                                .child(
                                    kit::button(
                                        "sessions-copy-id",
                                        t(L10nKey::SessionsCopyId),
                                        kit::BtnKind::Link,
                                    )
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                sid_copy.clone(),
                                            ));
                                        },
                                    ),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .pt(fs(4.))
                        .gap(fs(12.))
                        .flex_wrap()
                        .items_center()
                        .child(hide_btn)
                        .when_some(del_path, |r, p| {
                            r.child(
                                kit::button(
                                    "sess-detail-del",
                                    if is_zh {
                                        "删除会话文件"
                                    } else {
                                        "Delete session file"
                                    },
                                    kit::BtnKind::Danger,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        let Some((_, _, host)) = this.selected_sessions_host(cx)
                                        else {
                                            return;
                                        };
                                        let target = p.clone();
                                        cx.spawn(async move |weak, cx| {
                                            let _ = cx
                                                .background_executor()
                                                .spawn(async move { host.remove(&target, false) })
                                                .await;
                                            let _ = weak.update(cx, |this, cx| {
                                                this.page_sessions.detail = None;
                                                this.refresh_sessions_page(cx);
                                                cx.notify();
                                            });
                                        })
                                        .detach();
                                    },
                                )),
                            )
                        }),
                )
                .into_any_element()
        } else {
            div()
                .id("sessions-side-empty")
                .test_support()
                .pt(fs(48.))
                .text_size(fs(12.))
                .text_color(tk.k35)
                .child(t(L10nKey::SessionsDetailEmpty))
                .into_any_element()
        };

        let side_col = div()
            .id("sessions-side")
            .test_support()
            .w(fs(SIDE_W))
            .max_w(gpui_kit::relative(0.44))
            .flex_shrink_0()
            .min_h_0()
            .border_l_1()
            .border_color(tk.k08)
            .pl(fs(16.))
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "sessions-side-scrollbar",
                div()
                    .id("sessions-side-scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.page_sessions.side_scroll)
                    .child(side_content),
                &self.page_sessions.side_scroll,
            ));

        let delete_overlay = self.render_batch_delete_overlay(&tk, home.as_deref(), cx);

        v_flex()
            .id("settings-sessions")
            .test_support()
            .relative()
            .size_full()
            .min_h_0()
            .gap(fs(8.))
            .on_key_down(cx.listener(|this, ev: &gpui_kit::KeyDownEvent, _, cx| {
                if ev.keystroke.key == "escape"
                    && !ev.keystroke.modifiers.modified()
                    && this.page_sessions.delete_flow.is_some()
                {
                    this.cancel_batch_delete_modal(cx);
                    cx.stop_propagation();
                }
            }))
            .when(!pref_rows.is_empty(), |page| {
                page.child(
                    v_flex()
                        .flex_none()
                        .w_full()
                        .pb(fs(4.))
                        .border_b_1()
                        .border_color(tk.k08)
                        .children(pref_rows),
                )
            })
            .child(toolbar)
            .children(custom_range)
            .children(scan_err)
            .child(
                h_flex()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .gap(fs(16.))
                    .child(left_col)
                    .child(side_col),
            )
            .children(delete_overlay)
            .into_any_element()
    }
}
