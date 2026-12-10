//! 设置页「usage」分组。

use super::*;
use gpui_kit::AnyElement;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use lyrel_insights::usage::accounts::{
    Account, Authentication, Balance, Snapshot, UsageError, VerifiedSource,
};
use lyrel_insights::usage::browser::{
    Browser, BrowserError, BrowserReader, BrowserSelection, CookieProvider, ImportPermission,
    Profile, StorageSource, valid_command_cookie_name,
};
use lyrel_insights::usage::providers::{self, Pool, PoolKind, Provider};
use lyrel_insights::usage::{
    BalanceHttp, HttpSource, UsageRequest, platform, query, query_provider,
};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EditMode {
    Add(Provider),
    Rename(Uuid),
    Replace(Uuid, Provider),
    Remove(Uuid),
    Enhance(Uuid),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceKind {
    ApiKey,
    Session,
    Browser,
}

/// This page's own state; add fields here instead of touching `SettingsView`.
pub(super) struct State {
    scroll: gpui_kit::ScrollHandle,
    edit: Option<EditMode>,
    source_kind: SourceKind,
    submitting: bool,
    pending: HashSet<Uuid>,
    form_error: Option<UsageError>,
    selected_browser: Option<Browser>,
    profiles: Vec<Profile>,
    selected_profile_id: Option<String>,
    discovering: bool,
    discovery_version: u64,
    form_version: Arc<AtomicU64>,
    cookie_name_input: Option<Entity<InputState>>,
    poll_task: Option<gpui_kit::Task<()>>,
    poll_interval_secs: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            scroll: gpui_kit::ScrollHandle::new(),
            edit: None,
            source_kind: SourceKind::ApiKey,
            submitting: false,
            pending: HashSet::new(),
            form_error: None,
            selected_browser: None,
            profiles: Vec::new(),
            selected_profile_id: None,
            discovering: false,
            discovery_version: 0,
            form_version: Arc::new(AtomicU64::new(0)),
            cookie_name_input: None,
            poll_task: None,
            poll_interval_secs: 0,
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.form_version.fetch_add(1, Ordering::SeqCst);
        self.poll_task = None;
    }
}

struct ReqwestBalanceHttp;

impl BalanceHttp for ReqwestBalanceHttp {
    fn get(
        &self,
        request: &UsageRequest<'_>,
        _proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), UsageError> {
        use gpui_kit::http_client::HttpClient as _;
        use smol::io::AsyncReadExt as _;

        let client =
            reqwest_client::ReqwestClient::user_agent(concat!("lyrel/", env!("CARGO_PKG_VERSION")))
                .map_err(|_| UsageError::Network)?;

        let endpoint = request.endpoint();
        let auth = zeroize::Zeroizing::new(request.authorization_value());

        let http_req = if matches!(request.source, HttpSource::KimiWeb) {
            gpui_kit::http_client::Request::post(&endpoint)
                .header("Accept", "application/json")
                .header("Authorization", auth.as_str())
                .header("connect-protocol-version", "1")
                .header("Content-Type", "application/json")
                .body(gpui_kit::http_client::AsyncBody::from(
                    r#"{"mute_notice":false}"#.to_string(),
                ))
        } else if matches!(request.source, HttpSource::Provider(Provider::StepFun, _)) {
            let cookie = format!(
                "Oasis-Token={}",
                url::form_urlencoded::byte_serialize(
                    request.session_field("Oasis-Token").as_bytes()
                )
                .collect::<String>()
            );
            gpui_kit::http_client::Request::post(&endpoint)
                .header("Content-Type", "application/json")
                .header("Connect-Protocol-Version", "1")
                .header("oasis-appid", "10300")
                .header("oasis-platform", "web")
                .header("Origin", "https://platform.stepfun.com")
                .header("Referer", "https://platform.stepfun.com/")
                .header("Accept", "application/json")
                .header("Oasis-Token", auth.as_str())
                .header("Oasis-Webid", request.session_field("Oasis-Webid"))
                .header("Cookie", cookie)
                .body(gpui_kit::http_client::AsyncBody::from("{}".to_string()))
        } else if matches!(request.source, HttpSource::Provider(Provider::MiMo, _)) {
            gpui_kit::http_client::Request::get(&endpoint)
                .header("Accept", "application/json")
                .header("Cookie", auth.as_str())
                .header("Origin", "https://platform.xiaomimimo.com")
                .header("Referer", "https://platform.xiaomimimo.com/console/balance")
                .body(gpui_kit::http_client::AsyncBody::default())
        } else {
            gpui_kit::http_client::Request::get(&endpoint)
                .header("Accept", "application/json")
                .header(request.header_name(), auth.as_str())
                .body(gpui_kit::http_client::AsyncBody::default())
        }
        .map_err(|_| UsageError::Network)?;

        smol::block_on(async move {
            let mut resp = client
                .send(http_req)
                .await
                .map_err(|_| UsageError::Network)?;
            let status = resp.status().as_u16();
            let mut body = Vec::new();
            resp.body_mut()
                .read_to_end(&mut body)
                .await
                .map_err(|_| UsageError::Network)?;
            if body.len() > 64 * 1024 {
                return Err(UsageError::Response);
            }
            Ok((status, body))
        })
    }
}

fn available_sources(mode: EditMode) -> &'static [SourceKind] {
    match mode {
        EditMode::Enhance(_) => &[SourceKind::Session, SourceKind::Browser],
        EditMode::Add(p) | EditMode::Replace(_, p) => match p {
            Provider::CommandCode => &[SourceKind::ApiKey],
            Provider::StepFun | Provider::MiMo => &[SourceKind::Session, SourceKind::Browser],
            Provider::DeepSeek | Provider::Kimi => {
                &[SourceKind::ApiKey, SourceKind::Session, SourceKind::Browser]
            }
        },
        _ => &[],
    }
}

fn default_source_kind(mode: EditMode) -> SourceKind {
    available_sources(mode)
        .first()
        .copied()
        .unwrap_or(SourceKind::ApiKey)
}

fn browser_choices(provider: Provider, enhancement: bool) -> Vec<Browser> {
    #[cfg(not(target_os = "macos"))]
    let _ = (provider, enhancement);
    Browser::all()
        .iter()
        .copied()
        .filter(|browser| {
            #[cfg(target_os = "macos")]
            if *browser == Browser::Safari {
                return enhancement || provider == Provider::MiMo;
            }
            let _ = browser;
            true
        })
        .collect()
}

fn browser_error(error: BrowserError) -> UsageError {
    match error {
        BrowserError::Locked => UsageError::BrowserLocked,
        BrowserError::Denied => UsageError::BrowserDenied,
        BrowserError::NoSession | BrowserError::ProfileGone => UsageError::BrowserMissing,
        BrowserError::Unsupported => UsageError::BrowserUnsupported,
        BrowserError::SourceChanged => UsageError::BrowserChanged,
        BrowserError::Unreadable => UsageError::BrowserUnreadable,
        BrowserError::Protected => UsageError::BrowserProtected,
        #[cfg(target_os = "macos")]
        BrowserError::FullDiskAccess => UsageError::BrowserFullDiskAccess,
    }
}

fn cookie_provider(provider: Provider) -> Result<CookieProvider<'static>, UsageError> {
    match provider {
        Provider::StepFun => Ok(CookieProvider::StepFun),
        Provider::MiMo => Ok(CookieProvider::MiMo),
        _ => Err(UsageError::Authentication),
    }
}

fn bind_browser_identity(balance: &mut Balance, identity: Option<&str>) -> Result<(), UsageError> {
    if let (Balance::Provider(report), Some(identity)) = (balance, identity) {
        if report.identity.as_deref().is_some_and(|id| id != identity) {
            return Err(UsageError::BrowserChanged);
        }
        report.identity = Some(identity.to_owned());
    }
    Ok(())
}

enum VerifiedMaterial {
    ApiKey(zeroize::Zeroizing<String>),
    Session(platform::SessionMaterial),
    Browser(BrowserSelection, platform::SessionMaterial),
    ProviderSession(Provider, zeroize::Zeroizing<String>),
    ProviderBrowser(
        BrowserSelection,
        lyrel_insights::usage::browser::SessionMaterial,
    ),
    Cookies(Provider, BrowserSelection, zeroize::Zeroizing<String>),
}

impl VerifiedMaterial {
    fn secret(&self) -> &str {
        match self {
            Self::ApiKey(v) => v,
            Self::Session(v) => v.secret(),
            Self::Browser(_, v) => v.secret(),
            Self::ProviderSession(_, v) => v,
            Self::ProviderBrowser(_, v) => v.secret(),
            Self::Cookies(_, _, v) => v,
        }
    }

    fn http_source(&self) -> HttpSource {
        match self {
            Self::ApiKey(_) => HttpSource::Official,
            Self::Session(v) => HttpSource::Platform(v.kind()),
            Self::Browser(..) => HttpSource::Platform(platform::SessionKind::WebToken),
            Self::ProviderSession(provider, _) => {
                if *provider == Provider::Kimi {
                    HttpSource::KimiWeb
                } else {
                    HttpSource::Provider(*provider, 0)
                }
            }
            Self::ProviderBrowser(..) => HttpSource::KimiWeb,
            Self::Cookies(provider, ..) => HttpSource::Provider(*provider, 0),
        }
    }

    fn verified(&self) -> VerifiedSource<'_> {
        match self {
            Self::ApiKey(v) => VerifiedSource::ApiKey(v),
            Self::Session(v) => VerifiedSource::Session {
                kind: v.kind(),
                secret: v.secret(),
            },
            Self::Browser(selection, _) => VerifiedSource::Browser(selection.clone()),
            Self::ProviderSession(provider, secret) => VerifiedSource::ProviderSession {
                provider: *provider,
                secret,
            },
            Self::ProviderBrowser(selection, _) => VerifiedSource::Browser(selection.clone()),
            Self::Cookies(provider, selection, _) => VerifiedSource::BrowserCookies {
                provider: *provider,
                selection: selection.clone(),
            },
        }
    }
}

fn provider_monogram(provider: Provider) -> &'static str {
    match provider {
        Provider::Kimi => "K",
        Provider::CommandCode => "C",
        Provider::StepFun => "S",
        Provider::DeepSeek => "D",
        Provider::MiMo => "M",
    }
}

fn interface_label(provider: Provider, api_key: bool) -> &'static str {
    t(if provider == Provider::DeepSeek && api_key {
        L10nKey::UsageOfficialApi
    } else {
        L10nKey::UsagePrivateApi
    })
}

fn source_label(auth: &Authentication) -> String {
    match auth {
        Authentication::ManualApiKey { .. } => t(L10nKey::UsageApiSource).into(),
        Authentication::ManualSession { kind, .. } => format!(
            "{} · {}",
            t(L10nKey::UsageSessionSource),
            match kind {
                platform::SessionKind::WebToken => "userToken · Bearer",
                platform::SessionKind::HarnessGrant => "Harness grant · x-dsh-auth-token",
            }
        ),
        Authentication::ProviderSession { .. } => t(L10nKey::UsageSessionSource).into(),
        Authentication::BrowserLocalStorage { selection }
        | Authentication::BrowserCookies { selection, .. } => format!(
            "{} · {} · {}",
            t(L10nKey::UsageBrowserSource),
            selection.browser().label(),
            selection.label()
        ),
    }
}

fn cadence_label(secs: u64) -> &'static str {
    t(match secs {
        60 => L10nKey::UsageMinute,
        300 => L10nKey::UsageFiveMinutes,
        _ => L10nKey::UsageManual,
    })
}

fn error_text(error: UsageError) -> &'static str {
    t(match error {
        UsageError::Authentication => L10nKey::UsageAuthError,
        UsageError::IdentityMismatch => L10nKey::UsageIdentityMismatch,
        UsageError::RateLimited => L10nKey::UsageRateError,
        UsageError::Network => L10nKey::UsageNetworkError,
        UsageError::Credentials => L10nKey::UsageCredentialError,
        UsageError::Persistence => L10nKey::UsageSaveError,
        UsageError::Response => L10nKey::UsageResponseError,
        UsageError::Service => L10nKey::UsageServiceError,
        UsageError::Stale => L10nKey::UsageStaleError,
        UsageError::BrowserLocked => L10nKey::UsageBrowserLocked,
        UsageError::BrowserDenied => L10nKey::UsageBrowserDenied,
        UsageError::BrowserMissing => L10nKey::UsageBrowserMissing,
        UsageError::BrowserUnsupported => L10nKey::UsageBrowserUnsupported,
        UsageError::BrowserChanged => L10nKey::UsageBrowserChanged,
        UsageError::BrowserUnreadable => L10nKey::UsageBrowserUnreadable,
        UsageError::BrowserProtected => L10nKey::UsageBrowserProtected,
        UsageError::BrowserFullDiskAccess => L10nKey::UsageBrowserFullDiskAccess,
    })
}

fn pool_label(kind: PoolKind) -> &'static str {
    t(match kind {
        PoolKind::FiveHour => L10nKey::UsageFiveHour,
        PoolKind::Weekly => L10nKey::UsageWeekly,
        PoolKind::MonthlyTotal => L10nKey::UsageMonthlyTotal,
        PoolKind::MonthlyCode => L10nKey::UsageMonthlyCode,
        PoolKind::Monthly => L10nKey::UsageMonthly,
        PoolKind::Free => L10nKey::UsageFree,
        PoolKind::Booster => L10nKey::UsageBooster,
        PoolKind::Coding => L10nKey::UsageCoding,
        PoolKind::CodeFiveHour => L10nKey::UsageCodeFiveHour,
        PoolKind::CodeWeekly => L10nKey::UsageCodeWeekly,
        PoolKind::BoosterMonthly => L10nKey::UsageBoosterMonthly,
        PoolKind::RawBalance => L10nKey::UsageRawBalance,
        PoolKind::Balance => L10nKey::UsageBalance,
        PoolKind::Cash => L10nKey::UsageCash,
        PoolKind::Gift => L10nKey::UsageGift,
        PoolKind::Frozen => L10nKey::UsageFrozen,
        PoolKind::Overdraft => L10nKey::UsageOverdraft,
        PoolKind::SubscriptionCredit => L10nKey::UsageSubscriptionCredit,
        PoolKind::CreditBucket => L10nKey::UsageCreditBucket,
    })
}

fn remaining_ratio(pool: &Pool) -> Option<f64> {
    let remaining = pool.remaining.as_ref()?.parse::<f64>().ok()?;
    let limit = if pool.unit == "%" {
        100.
    } else {
        pool.limit.as_ref()?.parse::<f64>().ok()?
    };
    (remaining.is_finite() && remaining >= 0. && limit.is_finite() && limit > 0.)
        .then(|| (remaining / limit).clamp(0., 1.))
}

fn render_pool(
    account_id: Uuid,
    pool_idx: usize,
    pool: &Pool,
    percentages: bool,
    window: &mut Window,
    cx: &mut App,
) -> gpui_kit::Div {
    let tk = Tk::of(cx);
    let ratio = remaining_ratio(pool);
    let unit = if pool.unit == "requests" {
        t(L10nKey::UsageRequests)
    } else {
        &pool.unit
    };
    let mut metric = v_flex().min_w_0().gap(fs(4.)).child(
        h_flex()
            .flex_wrap()
            .items_center()
            .gap(fs(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(fs(13.))
                    .text_color(tk.fg)
                    .child(pool_label(pool.kind))
                    .when_some(pool.name.as_ref(), |label, name| {
                        label.child(format!(" · {name}"))
                    }),
            )
            .child(
                div()
                    .text_size(fs(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(tk.fg)
                    .child(if percentages {
                        ratio
                            .map(|v| format!("{:.0}%", v * 100.))
                            .unwrap_or_else(|| t(L10nKey::UsageUnknown).into())
                    } else {
                        format!(
                            "{} {} {unit}",
                            t(L10nKey::UsageRemaining),
                            pool.remaining
                                .as_deref()
                                .unwrap_or(t(L10nKey::UsageUnknown)),
                        )
                    }),
            ),
    );
    if let Some(ratio) = ratio {
        let bar_id = SharedString::from(format!("usage-pool-bar-{account_id}-{pool_idx}"));
        let animated = gpui_kit::base::transition(
            bar_id.clone(),
            ratio as f32,
            gpui_kit::base::Transition::new(crate::ui::motion::duration_ms(200, cx))
                .ease(gpui_kit::ease_out_quint()),
            window,
            cx,
        );
        metric = metric.child(
            div()
                .h(fs(4.))
                .w_full()
                .rounded(fs(2.))
                .overflow_hidden()
                .bg(tk.k08)
                .child(
                    div()
                        .id(bar_id)
                        .test_support()
                        .h_full()
                        .w(gpui_kit::relative(animated.clamp(0., 1.)))
                        .rounded(fs(2.))
                        .bg(tk.fg),
                ),
        );
    }
    let mut detail = h_flex()
        .flex_wrap()
        .gap(fs(8.))
        .text_size(fs(11.5))
        .text_color(tk.k5);
    for (label, value) in [
        (L10nKey::UsageUsed, &pool.used),
        (L10nKey::UsageLimit, &pool.limit),
    ] {
        if let Some(value) = value {
            detail = detail.child(format!("{} {value} {unit}", t(label)));
        }
    }
    if percentages
        && pool.used.is_some()
        && let Some(ratio) = ratio
    {
        detail = detail.child(format!(
            "{} {:.0}%",
            t(L10nKey::UsageUsed),
            (1. - ratio) * 100.
        ));
    }
    for (label, value) in [
        (L10nKey::UsageReset, &pool.reset),
        (L10nKey::UsageExpires, &pool.expires),
    ] {
        if let Some(value) = value {
            detail = detail.child(format!("{} {value}", t(label)));
        }
    }
    if pool.used.is_some() || pool.limit.is_some() || pool.reset.is_some() || pool.expires.is_some()
    {
        metric = metric.child(detail);
    }
    metric
}

impl SettingsView {
    fn sync_usage_poll_task(&mut self, cx: &mut Context<Self>) {
        let (interval_secs, has_enabled) = self
            .usage_accounts
            .as_ref()
            .map(|a| {
                (
                    a.stored.interval_secs,
                    a.stored
                        .accounts
                        .iter()
                        .any(|acc| acc.enabled && !acc.removing),
                )
            })
            .unwrap_or((0, false));
        let desired = if interval_secs > 0 && has_enabled {
            interval_secs
        } else {
            0
        };
        if desired == 0 {
            self.page_usage.poll_interval_secs = 0;
            self.page_usage.poll_task = None;
            return;
        }
        if self.page_usage.poll_interval_secs == desired && self.page_usage.poll_task.is_some() {
            return;
        }
        self.page_usage.poll_interval_secs = desired;
        self.page_usage.poll_task = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(desired))
                    .await;
                let keep_going = weak
                    .update(cx, |this, cx| {
                        let still_active = this.usage_accounts.as_ref().is_some_and(|a| {
                            a.stored.interval_secs == desired
                                && a.stored
                                    .accounts
                                    .iter()
                                    .any(|acc| acc.enabled && !acc.removing)
                        });
                        if still_active {
                            this.refresh_all_usage_accounts(cx);
                        }
                        still_active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        }));
    }

    fn discover_browser_profiles(&mut self, browser: Browser, cx: &mut Context<Self>) {
        self.page_usage.selected_browser = Some(browser);
        self.page_usage.discovery_version = self.page_usage.discovery_version.wrapping_add(1);
        let version = self.page_usage.discovery_version;
        self.page_usage.profiles.clear();
        self.page_usage.selected_profile_id = None;
        self.page_usage.discovering = true;
        self.page_usage.form_error = None;
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { BrowserReader::system().profiles(browser) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.page_usage.discovery_version != version {
                    return;
                }
                this.page_usage.discovering = false;
                match result {
                    Ok(profiles) => {
                        this.page_usage.selected_profile_id =
                            profiles.first().map(|p| p.id().to_owned());
                        this.page_usage.profiles = profiles;
                        if this.page_usage.profiles.is_empty() {
                            this.page_usage.form_error = Some(UsageError::BrowserMissing);
                        }
                    }
                    Err(err) => {
                        this.page_usage.form_error = Some(browser_error(err));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_usage_edit(&mut self, mode: EditMode, window: &mut Window, cx: &mut Context<Self>) {
        self.page_usage.form_version.fetch_add(1, Ordering::SeqCst);
        self.page_usage.discovery_version = self.page_usage.discovery_version.wrapping_add(1);
        self.page_usage.edit = Some(mode);
        self.page_usage.form_error = None;
        self.page_usage.selected_browser = None;
        self.page_usage.profiles.clear();
        self.page_usage.selected_profile_id = None;
        self.page_usage.discovering = false;
        self.usage_adding = matches!(mode, EditMode::Add(_));

        let existing_name = match mode {
            EditMode::Add(_) => String::new(),
            EditMode::Rename(id)
            | EditMode::Replace(id, _)
            | EditMode::Remove(id)
            | EditMode::Enhance(id) => self
                .usage_accounts
                .as_ref()
                .and_then(|a| a.account(id))
                .map(|a| a.name.clone())
                .unwrap_or_default(),
        };

        let provider = match mode {
            EditMode::Add(p) | EditMode::Replace(_, p) => p,
            EditMode::Enhance(_) => Provider::CommandCode,
            _ => Provider::DeepSeek,
        };
        self.usage_adding_provider = provider.label();
        self.page_usage.source_kind = match mode {
            EditMode::Replace(id, _) => self
                .usage_accounts
                .as_ref()
                .and_then(|a| a.account(id))
                .map(|a| match a.auth {
                    Authentication::ManualApiKey { .. } => SourceKind::ApiKey,
                    Authentication::ManualSession { .. }
                    | Authentication::ProviderSession { .. } => SourceKind::Session,
                    Authentication::BrowserLocalStorage { .. }
                    | Authentication::BrowserCookies { .. } => SourceKind::Browser,
                })
                .unwrap_or_else(|| default_source_kind(mode)),
            _ => default_source_kind(mode),
        };

        let name_placeholder = t(L10nKey::UsageName);
        let key_placeholder = match (mode, self.page_usage.source_kind) {
            (EditMode::Enhance(_), _) => t(L10nKey::UsageCookieInput),
            (_, SourceKind::ApiKey) => t(L10nKey::UsageApiKey),
            _ => t(L10nKey::UsageSessionInput),
        };
        self.usage_name_input = Some(cx.new(|cx| {
            let mut inp = InputState::new(window, cx).placeholder(name_placeholder);
            if !existing_name.is_empty() {
                inp = inp.default_value(existing_name);
            }
            inp
        }));
        self.usage_token_input = Some(cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(key_placeholder)
                .masked(true)
        }));
        self.page_usage.cookie_name_input = if matches!(mode, EditMode::Enhance(_)) {
            let cookie_ph = t(L10nKey::UsageCommandCookieName);
            Some(cx.new(|cx| InputState::new(window, cx).placeholder(cookie_ph)))
        } else {
            None
        };
        cx.notify();
    }

    fn close_usage_edit(&mut self, cx: &mut Context<Self>) {
        self.page_usage.form_version.fetch_add(1, Ordering::SeqCst);
        self.page_usage.discovery_version = self.page_usage.discovery_version.wrapping_add(1);
        self.page_usage.edit = None;
        self.page_usage.form_error = None;
        self.page_usage.selected_browser = None;
        self.page_usage.profiles.clear();
        self.page_usage.selected_profile_id = None;
        self.page_usage.discovering = false;
        self.page_usage.cookie_name_input = None;
        self.usage_adding = false;
        self.usage_name_input = None;
        self.usage_token_input = None;
        cx.notify();
    }

    fn refresh_usage_account(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.page_usage.pending.contains(&id) {
            return;
        }
        let Some(accs) = self.usage_accounts.as_mut() else {
            return;
        };
        let Some(acc) = accs.account(id).cloned() else {
            return;
        };
        let Some(ticket) = accs.begin_refresh(id) else {
            return;
        };
        let auth = acc.auth.clone();
        let provider = acc.provider;
        let secret_res = if matches!(
            auth,
            Authentication::BrowserLocalStorage { .. } | Authentication::BrowserCookies { .. }
        ) {
            Ok(None)
        } else {
            accs.secret(id).map(|s| Some(zeroize::Zeroizing::new(s)))
        };
        let enhancement_secret = accs.enhancement_secret(id);
        let enhancement_browser = acc.enhancement_browser.clone();
        let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());

        self.page_usage.pending.insert(id);
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let reader = BrowserReader::system();
                    let mut result = secret_res.and_then(|secret| match auth {
                        Authentication::ManualApiKey { .. } => query_provider(
                            &ReqwestBalanceHttp,
                            provider,
                            HttpSource::Official,
                            secret.as_deref().map_or("", String::as_str),
                            proxy.as_deref(),
                        ),
                        Authentication::ManualSession { kind, .. } => query(
                            &ReqwestBalanceHttp,
                            HttpSource::Platform(kind),
                            secret.as_deref().map_or("", String::as_str),
                            proxy.as_deref(),
                        ),
                        Authentication::ProviderSession { provider, .. } => query_provider(
                            &ReqwestBalanceHttp,
                            provider,
                            if provider == Provider::Kimi {
                                HttpSource::KimiWeb
                            } else {
                                HttpSource::Provider(provider, 0)
                            },
                            secret.as_deref().map_or("", String::as_str),
                            proxy.as_deref(),
                        ),
                        Authentication::BrowserLocalStorage { selection } => {
                            if provider == Provider::Kimi {
                                let material = reader
                                    .resolve_for(&selection, StorageSource::Kimi)
                                    .map_err(browser_error)?;
                                let mut balance = query_provider(
                                    &ReqwestBalanceHttp,
                                    provider,
                                    HttpSource::KimiWeb,
                                    material.secret(),
                                    proxy.as_deref(),
                                )?;
                                bind_browser_identity(&mut balance, material.identity())?;
                                Ok(balance)
                            } else {
                                let material = reader.resolve(&selection).map_err(browser_error)?;
                                let parsed = platform::parse_browser(material.secret())?;
                                query(
                                    &ReqwestBalanceHttp,
                                    HttpSource::Platform(platform::SessionKind::WebToken),
                                    parsed.secret(),
                                    proxy.as_deref(),
                                )
                            }
                        }
                        Authentication::BrowserCookies {
                            selection,
                            provider,
                        } => {
                            let material = reader
                                .resolve_cookies(&selection, cookie_provider(provider)?)
                                .map_err(browser_error)?;
                            let parsed = providers::parse_session(provider, material.secret())?;
                            query(
                                &ReqwestBalanceHttp,
                                HttpSource::Provider(provider, 0),
                                &parsed,
                                proxy.as_deref(),
                            )
                        }
                    });
                    if let Ok(Balance::Provider(report)) = &mut result
                        && report.provider == Provider::CommandCode
                    {
                        let enhancement = if let Some(selection) = enhancement_browser {
                            selection
                                .cookie_name()
                                .ok_or(UsageError::BrowserChanged)
                                .and_then(|name| {
                                    reader
                                        .resolve_cookies(
                                            &selection,
                                            CookieProvider::CommandCode(name),
                                        )
                                        .map_err(browser_error)
                                        .and_then(|m| providers::command_code::session(m.secret()))
                                        .map(Some)
                                })
                        } else {
                            enhancement_secret
                        };
                        match enhancement {
                            Ok(Some(cookie)) => {
                                if let Err(err) = providers::command_code::enhance(
                                    &ReqwestBalanceHttp,
                                    &cookie,
                                    report,
                                    proxy.as_deref(),
                                ) {
                                    report.enhancement = Some(err);
                                }
                            }
                            Err(err) => report.enhancement = Some(err),
                            Ok(None) => {}
                        }
                    }
                    result
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(accs) = this.usage_accounts.as_mut() {
                    accs.finish_refresh(ticket, result, now_secs());
                }
                this.page_usage.pending.remove(&id);
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_all_usage_accounts(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<Uuid> = self
            .usage_accounts
            .as_ref()
            .map(|a| {
                a.stored
                    .accounts
                    .iter()
                    .filter(|acc| acc.enabled && !acc.removing)
                    .map(|acc| acc.id)
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.refresh_usage_account(id, cx);
        }
    }

    fn submit_usage_edit(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = self.page_usage.edit else {
            return;
        };
        if self.page_usage.submitting {
            return;
        }
        match mode {
            EditMode::Remove(id) => {
                if let Some(accs) = self.usage_accounts.as_mut() {
                    if let Err(err) = accs.remove(id) {
                        self.page_usage.form_error = Some(err);
                    } else {
                        self.sync_usage_poll_task(cx);
                        self.close_usage_edit(cx);
                        return;
                    }
                }
                cx.notify();
            }
            EditMode::Rename(id) => {
                let name = self
                    .usage_name_input
                    .as_ref()
                    .map(|i| i.read(cx).value().trim().to_string())
                    .unwrap_or_default();
                if name.is_empty() {
                    return;
                }
                if let Some(accs) = self.usage_accounts.as_mut() {
                    if let Err(err) = accs.rename(id, &name) {
                        self.page_usage.form_error = Some(err);
                    } else {
                        self.close_usage_edit(cx);
                        return;
                    }
                }
                cx.notify();
            }
            EditMode::Enhance(id) => {
                let from_browser = self.page_usage.source_kind == SourceKind::Browser;
                let cookie_name = self
                    .page_usage
                    .cookie_name_input
                    .as_ref()
                    .map(|i| i.read(cx).value().trim().to_string())
                    .unwrap_or_default();
                let manual_secret = zeroize::Zeroizing::new(
                    self.usage_token_input
                        .as_ref()
                        .map(|i| i.read(cx).value().trim().to_string())
                        .unwrap_or_default(),
                );
                let profile = self
                    .page_usage
                    .selected_profile_id
                    .as_ref()
                    .and_then(|pid| {
                        self.page_usage
                            .profiles
                            .iter()
                            .find(|p| p.id() == pid)
                            .cloned()
                    });
                if from_browser {
                    if !valid_command_cookie_name(&cookie_name)
                        || self.page_usage.discovering
                        || profile.is_none()
                    {
                        self.page_usage.form_error = Some(if profile.is_none() {
                            UsageError::BrowserMissing
                        } else {
                            UsageError::Authentication
                        });
                        cx.notify();
                        return;
                    }
                } else if manual_secret.is_empty() {
                    return;
                }
                let Some(accs) = self.usage_accounts.as_mut() else {
                    return;
                };
                let Some(ticket) = accs.begin_replace(id) else {
                    self.page_usage.form_error = Some(UsageError::Stale);
                    cx.notify();
                    return;
                };
                let key_res = accs.secret(id).map(zeroize::Zeroizing::new);
                let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
                let gate = self.page_usage.form_version.clone();
                let version = gate.load(Ordering::SeqCst);

                self.page_usage.submitting = true;
                self.page_usage.form_error = None;
                cx.notify();

                cx.spawn(async move |weak, cx| {
                    let verified = cx
                        .background_executor()
                        .spawn(async move {
                            let (selection, cookie) = if from_browser {
                                if gate.load(Ordering::SeqCst) != version {
                                    return Err(UsageError::Stale);
                                }
                                let profile = profile.ok_or(UsageError::BrowserMissing)?;
                                let (selection, material) = BrowserReader::system()
                                    .import_cookies(
                                        &profile,
                                        CookieProvider::CommandCode(&cookie_name),
                                        &ImportPermission::for_form(gate.clone(), version),
                                    )
                                    .map_err(browser_error)?;
                                (
                                    Some(selection),
                                    providers::command_code::session(material.secret())?,
                                )
                            } else {
                                (None, providers::command_code::session(&manual_secret)?)
                            };
                            let key = key_res?;
                            let mut report = providers::command_code::query(
                                &ReqwestBalanceHttp,
                                &key,
                                proxy.as_deref(),
                            )?;
                            providers::command_code::enhance(
                                &ReqwestBalanceHttp,
                                &cookie,
                                &mut report,
                                proxy.as_deref(),
                            )?;
                            Ok((selection, cookie, report))
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        this.page_usage.submitting = false;
                        let stale = this.page_usage.form_version.load(Ordering::SeqCst) != version;
                        if let Some(accs) = this.usage_accounts.as_mut() {
                            if stale {
                                accs.fail_enhancement(ticket, UsageError::Stale);
                                cx.notify();
                                return;
                            }
                            let save_res = verified.and_then(|(selection, cookie, report)| {
                                if let Some(selection) = selection {
                                    accs.save_browser_enhancement(
                                        ticket,
                                        selection,
                                        report,
                                        now_secs(),
                                    )
                                } else {
                                    accs.save_enhancement(ticket, &cookie, report, now_secs())
                                }
                            });
                            match save_res {
                                Ok(()) => {
                                    this.close_usage_edit(cx);
                                    return;
                                }
                                Err(err) => {
                                    accs.fail_enhancement(ticket, err);
                                    this.page_usage.form_error = Some(err);
                                }
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            EditMode::Add(provider) | EditMode::Replace(_, provider) => {
                let name = self
                    .usage_name_input
                    .as_ref()
                    .map(|i| i.read(cx).value().trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| provider.label().into());
                let source_kind = self.page_usage.source_kind;
                let secret = zeroize::Zeroizing::new(
                    self.usage_token_input
                        .as_ref()
                        .map(|i| i.read(cx).value().trim().to_string())
                        .unwrap_or_default(),
                );
                let profile = self
                    .page_usage
                    .selected_profile_id
                    .as_ref()
                    .and_then(|pid| {
                        self.page_usage
                            .profiles
                            .iter()
                            .find(|p| p.id() == pid)
                            .cloned()
                    });
                if source_kind == SourceKind::Browser {
                    if self.page_usage.discovering || profile.is_none() {
                        self.page_usage.form_error = Some(UsageError::BrowserMissing);
                        cx.notify();
                        return;
                    }
                } else if secret.is_empty() {
                    return;
                }
                let replace_query = if let EditMode::Replace(id, _) = mode {
                    self.usage_accounts
                        .as_mut()
                        .and_then(|accs| accs.begin_replace(id))
                } else {
                    None
                };
                let proxy = cx.try_global::<Config>().and_then(|c| c.http_proxy.clone());
                let gate = self.page_usage.form_version.clone();
                let version = gate.load(Ordering::SeqCst);

                self.page_usage.submitting = true;
                self.page_usage.form_error = None;
                cx.notify();

                cx.spawn(async move |weak, cx| {
                    let fetched = cx
                        .background_executor()
                        .spawn(async move {
                            let reader = BrowserReader::system();
                            let material = match (provider, source_kind) {
                                (
                                    Provider::DeepSeek | Provider::Kimi | Provider::CommandCode,
                                    SourceKind::ApiKey,
                                ) => VerifiedMaterial::ApiKey(secret),
                                (Provider::DeepSeek, SourceKind::Session) => {
                                    VerifiedMaterial::Session(platform::parse_manual(&secret)?)
                                }
                                (Provider::Kimi, SourceKind::Session) => {
                                    VerifiedMaterial::ProviderSession(
                                        provider,
                                        providers::kimi::session(&secret)?,
                                    )
                                }
                                (Provider::CommandCode, _) => {
                                    return Err(UsageError::Authentication);
                                }
                                (Provider::DeepSeek | Provider::Kimi, SourceKind::Browser) => {
                                    let profile = profile.ok_or(UsageError::BrowserMissing)?;
                                    if provider == Provider::Kimi {
                                        let (selection, mat) = reader
                                            .import_for(&profile, StorageSource::Kimi)
                                            .map_err(browser_error)?;
                                        providers::kimi::session(mat.secret())?;
                                        VerifiedMaterial::ProviderBrowser(selection, mat)
                                    } else {
                                        let (selection, mat) =
                                            reader.import(&profile).map_err(browser_error)?;
                                        VerifiedMaterial::Browser(
                                            selection,
                                            platform::parse_browser(mat.secret())?,
                                        )
                                    }
                                }
                                (_, SourceKind::Session) => VerifiedMaterial::ProviderSession(
                                    provider,
                                    providers::parse_manual(provider, &secret)?,
                                ),
                                (_, SourceKind::Browser) => {
                                    let profile = profile.ok_or(UsageError::BrowserMissing)?;
                                    let (selection, mat) = reader
                                        .import_cookies(
                                            &profile,
                                            cookie_provider(provider)?,
                                            &ImportPermission::for_form(gate.clone(), version),
                                        )
                                        .map_err(browser_error)?;
                                    VerifiedMaterial::Cookies(
                                        provider,
                                        selection,
                                        providers::parse_session(provider, mat.secret())?,
                                    )
                                }
                                (_, SourceKind::ApiKey) => return Err(UsageError::Authentication),
                            };
                            let mut balance = query_provider(
                                &ReqwestBalanceHttp,
                                provider,
                                material.http_source(),
                                material.secret(),
                                proxy.as_deref(),
                            )?;
                            if let VerifiedMaterial::ProviderBrowser(_, mat) = &material {
                                bind_browser_identity(&mut balance, mat.identity())?;
                            }
                            Ok::<_, UsageError>((material, balance))
                        })
                        .await;
                    let _ = weak.update(cx, |this, cx| {
                        this.page_usage.submitting = false;
                        let stale = this.page_usage.form_version.load(Ordering::SeqCst) != version;
                        if stale {
                            if let (Some(q), Some(accs)) =
                                (replace_query, this.usage_accounts.as_mut())
                            {
                                accs.fail_replace(q, UsageError::Stale);
                            }
                            cx.notify();
                            return;
                        }
                        match fetched {
                            Ok((material, balance)) => {
                                if let Some(accs) = this.usage_accounts.as_mut() {
                                    match accs.save_verified(
                                        replace_query,
                                        &name,
                                        material.verified(),
                                        balance,
                                        now_secs(),
                                    ) {
                                        Ok(_) => {
                                            this.sync_usage_poll_task(cx);
                                            this.close_usage_edit(cx);
                                            return;
                                        }
                                        Err(err) => {
                                            this.page_usage.form_error = Some(err);
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                if let (Some(q), Some(accs)) =
                                    (replace_query, this.usage_accounts.as_mut())
                                {
                                    accs.fail_replace(q, err);
                                }
                                this.page_usage.form_error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
    }

    fn render_usage_edit_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mode = self.page_usage.edit?;
        let tk = Tk::of(cx);
        let submitting = self.page_usage.submitting;
        let title_key = match mode {
            EditMode::Add(_) => L10nKey::UsageAdd,
            EditMode::Rename(_) => L10nKey::UsageRename,
            EditMode::Replace(_, _) => L10nKey::UsageReplace,
            EditMode::Remove(_) => L10nKey::UsageRemove,
            EditMode::Enhance(_) => L10nKey::UsageEnhance,
        };
        let mut card = v_flex()
            .id("usage-edit-card")
            .w_full()
            .p(fs(14.))
            .gap(fs(10.))
            .rounded(fs(8.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(tk.k04)
            .child(
                h_flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(fs(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(tk.fg)
                            .child(match mode {
                                EditMode::Add(p) | EditMode::Replace(_, p) => {
                                    format!("{} · {}", t(title_key), p.label())
                                }
                                EditMode::Enhance(_) => {
                                    format!("{} · {}", t(title_key), Provider::CommandCode.label())
                                }
                                _ => t(title_key).to_string(),
                            }),
                    )
                    .child(
                        Button::new("usage-edit-close")
                            .ghost()
                            .xsmall()
                            .label("×")
                            .disabled(submitting)
                            .on_click(cx.listener(|this, _, _, cx| this.close_usage_edit(cx))),
                    ),
            );

        match mode {
            EditMode::Remove(_) => {
                let name = self
                    .usage_name_input
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .unwrap_or_default();
                card = card
                    .child(
                        div()
                            .text_size(fs(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.fg)
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(tk.k5)
                            .child(t(L10nKey::UsageRemoveWarning)),
                    );
            }
            EditMode::Rename(_) => {
                if let Some(inp) = self.usage_name_input.as_ref() {
                    card = card.child(kit::text_field(inp, false, false, &tk, cx));
                }
            }
            EditMode::Add(_) | EditMode::Replace(_, _) | EditMode::Enhance(_) => {
                let is_enhance = matches!(mode, EditMode::Enhance(_));
                let provider = if is_enhance {
                    Provider::CommandCode
                } else {
                    match mode {
                        EditMode::Add(p) | EditMode::Replace(_, p) => p,
                        _ => Provider::DeepSeek,
                    }
                };
                let sources = available_sources(mode);
                if sources.len() > 1 {
                    let cur = self.page_usage.source_kind;
                    let mut source_bar = h_flex().gap(fs(6.)).items_center().flex_wrap();
                    for &src in sources {
                        let (btn_id, label_key) = match src {
                            SourceKind::ApiKey => ("usage-src-apikey", L10nKey::UsageApiSource),
                            SourceKind::Session => {
                                ("usage-src-session", L10nKey::UsageSessionSource)
                            }
                            SourceKind::Browser => {
                                ("usage-src-browser", L10nKey::UsageBrowserSource)
                            }
                        };
                        source_bar = source_bar.child(
                            Button::new(btn_id)
                                .xsmall()
                                .when(cur == src, |b| b.primary())
                                .when(cur != src, |b| b.ghost())
                                .label(t(label_key))
                                .disabled(submitting)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.page_usage.source_kind = src;
                                    this.page_usage.form_error = None;
                                    cx.notify();
                                })),
                        );
                    }
                    card = card.child(source_bar);
                }

                if !is_enhance && let Some(inp) = self.usage_name_input.as_ref() {
                    card = card.child(kit::text_field(inp, false, false, &tk, cx));
                }

                if self.page_usage.source_kind == SourceKind::Browser {
                    let browsers = browser_choices(provider, is_enhance);
                    let cur_browser = self.page_usage.selected_browser;
                    let browser_label: SharedString = cur_browser
                        .map(|b| b.label().into())
                        .unwrap_or_else(|| t(L10nKey::UsageChooseBrowser).into());
                    let entity = cx.entity().downgrade();
                    let browser_btn = Button::new("usage-browser-picker")
                        .small()
                        .ghost()
                        .label(browser_label)
                        .disabled(submitting)
                        .dropdown_menu_with_anchor(
                            gpui_kit::Anchor::TopLeft,
                            move |mut menu, _, _| {
                                for b in &browsers {
                                    let b = *b;
                                    let ent = entity.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(b.label())
                                            .checked(cur_browser == Some(b))
                                            .on_click(move |_, _, cx| {
                                                let _ = ent.update(cx, |this, cx| {
                                                    this.discover_browser_profiles(b, cx);
                                                });
                                            }),
                                    );
                                }
                                menu
                            },
                        );

                    let profile_items: Vec<(String, String)> = self
                        .page_usage
                        .profiles
                        .iter()
                        .map(|p| (p.id().to_owned(), p.label().to_owned()))
                        .collect();
                    let cur_profile_id = self.page_usage.selected_profile_id.clone();
                    let profile_label: SharedString = if self.page_usage.discovering {
                        t(L10nKey::UsageLoading).into()
                    } else {
                        cur_profile_id
                            .as_ref()
                            .and_then(|pid| {
                                profile_items
                                    .iter()
                                    .find(|(id, _)| id == pid)
                                    .map(|(_, label)| label.clone().into())
                            })
                            .unwrap_or_else(|| t(L10nKey::UsageChooseProfile).into())
                    };
                    let entity2 = cx.entity().downgrade();
                    let profile_btn = Button::new("usage-profile-picker")
                        .small()
                        .ghost()
                        .label(profile_label)
                        .disabled(
                            submitting
                                || cur_browser.is_none()
                                || self.page_usage.discovering
                                || profile_items.is_empty(),
                        )
                        .dropdown_menu_with_anchor(
                            gpui_kit::Anchor::TopLeft,
                            move |mut menu, _, _| {
                                for (pid, plabel) in &profile_items {
                                    let pid = pid.clone();
                                    let checked = cur_profile_id.as_deref() == Some(pid.as_str());
                                    let ent = entity2.clone();
                                    menu = menu.item(
                                        PopupMenuItem::new(plabel.clone())
                                            .checked(checked)
                                            .on_click(move |_, _, cx| {
                                                let _ = ent.update(cx, |this, cx| {
                                                    this.page_usage.selected_profile_id =
                                                        Some(pid.clone());
                                                    this.page_usage.form_error = None;
                                                    cx.notify();
                                                });
                                            }),
                                    );
                                }
                                menu
                            },
                        );

                    card = card.child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(fs(8.))
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::UsageBrowser)),
                            )
                            .child(browser_btn)
                            .child(
                                div()
                                    .text_size(fs(12.))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::UsageProfile)),
                            )
                            .child(profile_btn),
                    );

                    if is_enhance
                        && let Some(cookie_inp) = self.page_usage.cookie_name_input.as_ref()
                    {
                        card = card
                            .child(kit::text_field(cookie_inp, false, false, &tk, cx))
                            .child(
                                div()
                                    .text_size(fs(11.5))
                                    .text_color(tk.k5)
                                    .child(t(L10nKey::UsageCommandCookieNameHelp)),
                            );
                    }
                } else if let Some(inp) = self.usage_token_input.as_ref() {
                    card = card.child(kit::secret_field(inp, false, &tk, cx));
                }

                let hint_key = if is_enhance {
                    match self.page_usage.source_kind {
                        SourceKind::Browser => L10nKey::UsageCommandBrowserHelp,
                        _ => L10nKey::UsageCommandSessionHelp,
                    }
                } else {
                    match (provider, self.page_usage.source_kind) {
                        (Provider::DeepSeek, SourceKind::ApiKey) => L10nKey::UsageOfficial,
                        (Provider::DeepSeek, SourceKind::Session) => L10nKey::UsageSessionHelp,
                        (Provider::DeepSeek | Provider::Kimi, SourceKind::Browser) => {
                            L10nKey::UsageBrowserHelp
                        }
                        (Provider::Kimi, SourceKind::ApiKey) => L10nKey::UsageKimiDisclosure,
                        (Provider::Kimi, SourceKind::Session) => L10nKey::UsageKimiHelp,
                        (Provider::CommandCode, _) => L10nKey::UsageCommandDisclosure,
                        (Provider::StepFun, SourceKind::Browser)
                        | (Provider::MiMo, SourceKind::Browser) => L10nKey::UsageCookieBrowserHelp,
                        (Provider::StepFun, _) => L10nKey::UsageStepFunHelp,
                        (Provider::MiMo, _) => L10nKey::UsageMiMoHelp,
                    }
                };
                card = card.child(
                    div()
                        .text_size(fs(11.5))
                        .text_color(tk.k5)
                        .child(t(hint_key)),
                );
            }
        }

        if let Some(err) = self.page_usage.form_error {
            card = card.child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.danger)
                    .child(error_text(err)),
            );
        }

        let submit_label = if submitting {
            t(L10nKey::UsageLoading)
        } else {
            match mode {
                EditMode::Add(_) => t(L10nKey::UsageVerify),
                EditMode::Replace(_, _) => t(L10nKey::UsageVerifyReplace),
                EditMode::Enhance(_) => t(L10nKey::UsageVerify),
                EditMode::Rename(_) => t(L10nKey::UsageSave),
                EditMode::Remove(_) => t(L10nKey::UsageRemoveCommit),
            }
        };

        card = card.child(
            h_flex()
                .justify_end()
                .gap(fs(8.))
                .child(
                    kit::button(
                        "usage-add-cancel",
                        t(L10nKey::UsageCancel),
                        kit::BtnKind::Secondary,
                    )
                    .disabled(submitting)
                    .on_click(cx.listener(|this, _, _, cx| this.close_usage_edit(cx))),
                )
                .child(
                    kit::button(
                        "usage-add-save",
                        submit_label,
                        if matches!(mode, EditMode::Remove(_)) {
                            kit::BtnKind::Danger
                        } else {
                            kit::BtnKind::Primary
                        },
                    )
                    .disabled(submitting)
                    .on_click(cx.listener(|this, _, _, cx| this.submit_usage_edit(cx))),
                ),
        );

        Some(card.into_any_element())
    }

    fn render_usage_account_metadata(
        &self,
        account: &Account,
        cx: &Context<Self>,
    ) -> gpui_kit::Div {
        let tk = Tk::of(cx);
        let mut metadata = h_flex()
            .min_w_0()
            .flex_wrap()
            .items_center()
            .gap(fs(8.))
            .text_size(fs(11.5))
            .text_color(tk.k5);
        if let Some(Snapshot {
            balance: Balance::Provider(report),
            ..
        }) = &account.snapshot
        {
            if let Some(identity) = &report.identity {
                metadata = metadata.child(format!("{}: {identity}", t(L10nKey::UsageIdentity)));
            } else {
                metadata = metadata.child(format!(
                    "{}: {}",
                    t(L10nKey::UsageIdentity),
                    t(L10nKey::UsageUnknown)
                ));
            }
            if let Some(plan) = &report.plan {
                metadata = metadata.child(plan.clone());
            }
            if let Some(expires) = &report.plan_expires {
                metadata = metadata.child(format!(
                    "{} · {} {expires}",
                    t(L10nKey::UsagePlan),
                    t(L10nKey::UsageExpires)
                ));
            }
        }
        metadata = metadata.child(
            div()
                .min_w_0()
                .rounded(fs(4.))
                .px(fs(6.))
                .py(fs(1.))
                .bg(tk.k06)
                .child(source_label(&account.auth)),
        );
        if account.provider == Provider::DeepSeek
            && !matches!(account.auth, Authentication::ManualApiKey { .. })
        {
            metadata = metadata.child(interface_label(account.provider, false));
        }
        metadata.child(
            div()
                .text_color(if account.removing { tk.danger } else { tk.k5 })
                .child(t(if account.removing {
                    L10nKey::UsageRemoving
                } else if self.page_usage.pending.contains(&account.id) || account.busy {
                    L10nKey::UsageLoading
                } else if !account.enabled {
                    L10nKey::UsageDisabled
                } else {
                    L10nKey::UsageEnabled
                })),
        )
    }

    fn render_usage_account(
        &self,
        account: &Account,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let id = account.id;
        let provider = account.provider;
        let enabled = account.enabled;
        let blocked = account.removing || self.page_usage.submitting;
        let pending = self.page_usage.pending.contains(&id) || account.busy;
        let command_code = provider == Provider::CommandCode;
        let entity = cx.entity().downgrade();

        let menu = Button::new(SharedString::from(format!("usage-more-{id}")))
            .small()
            .ghost()
            .icon(IconName::Ellipsis)
            .accessibility_label(format!("{} · {}", t(L10nKey::UsageMore), account.name))
            .tooltip(t(L10nKey::UsageMore))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                let rename_ent = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(L10nKey::UsageRename))
                        .disabled(blocked)
                        .on_click(move |_, window, cx| {
                            let _ = rename_ent.update(cx, |this, cx| {
                                this.open_usage_edit(EditMode::Rename(id), window, cx);
                            });
                        }),
                );
                let replace_ent = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(L10nKey::UsageReplace))
                        .disabled(blocked)
                        .on_click(move |_, window, cx| {
                            let _ = replace_ent.update(cx, |this, cx| {
                                this.open_usage_edit(EditMode::Replace(id, provider), window, cx);
                            });
                        }),
                );
                if command_code {
                    let enhance_ent = entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t(L10nKey::UsageEnhance))
                            .disabled(blocked)
                            .on_click(move |_, window, cx| {
                                let _ = enhance_ent.update(cx, |this, cx| {
                                    this.open_usage_edit(EditMode::Enhance(id), window, cx);
                                });
                            }),
                    );
                }
                let toggle_ent = entity.clone();
                menu = menu.item(
                    PopupMenuItem::new(t(if enabled {
                        L10nKey::UsageDisable
                    } else {
                        L10nKey::UsageEnable
                    }))
                    .disabled(blocked)
                    .on_click(move |_, _, cx| {
                        let _ = toggle_ent.update(cx, |this, cx| {
                            if let Some(accs) = this.usage_accounts.as_mut() {
                                let _ = accs.set_enabled(id, !enabled);
                            }
                            this.sync_usage_poll_task(cx);
                            cx.notify();
                        });
                    }),
                );
                let remove_ent = entity.clone();
                menu.separator().item(
                    PopupMenuItem::new(t(L10nKey::UsageRemove))
                        .danger()
                        .disabled(blocked)
                        .on_click(move |_, window, cx| {
                            let _ = remove_ent.update(cx, |this, cx| {
                                this.open_usage_edit(EditMode::Remove(id), window, cx);
                            });
                        }),
                )
            });

        let mut row = v_flex()
            .id(SharedString::from(format!("usage-account-{id}")))
            .test_support()
            .aria_label(account.name.clone())
            .w_full()
            .min_w_0()
            .gap(fs(8.))
            .p(fs(12.))
            .rounded(fs(6.))
            .border_1()
            .border_color(cx.theme().border)
            .bg(tk.k04)
            .child(
                h_flex()
                    .items_start()
                    .gap(fs(4.))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(fs(4.))
                            .child(
                                div()
                                    .text_size(fs(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(tk.fg)
                                    .child(account.name.clone()),
                            )
                            .child(self.render_usage_account_metadata(account, cx)),
                    )
                    .child(
                        Button::new(SharedString::from(format!("usage-refresh-{id}")))
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .accessibility_label(format!(
                                "{} · {}",
                                t(L10nKey::UsageRefresh),
                                account.name
                            ))
                            .tooltip(t(L10nKey::UsageRefresh))
                            .loading(pending)
                            .disabled(!enabled || account.removing || pending)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.refresh_usage_account(id, cx);
                            })),
                    )
                    .child(menu),
            );

        if let Some(snapshot) = &account.snapshot {
            match &snapshot.balance {
                Balance::Official(balance) => {
                    for line in &balance.balance_infos {
                        row = row
                            .child(
                                h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(fs(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(fs(12.))
                                            .text_color(tk.k5)
                                            .child(t(L10nKey::UsageBalance)),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tk.fg)
                                            .child(format!(
                                                "{} {}",
                                                line.total_balance, line.currency
                                            )),
                                    ),
                            )
                            .child(div().text_size(fs(11.5)).text_color(tk.k5).child(format!(
                                "{} {} {} · {} {} {}",
                                t(L10nKey::UsageGranted),
                                line.granted_balance,
                                line.currency,
                                t(L10nKey::UsageToppedUp),
                                line.topped_up_balance,
                                line.currency
                            )));
                    }
                    row = row.child(div().text_size(fs(11.5)).text_color(tk.k5).child(t(
                        if balance.is_available {
                            L10nKey::UsageAvailable
                        } else {
                            L10nKey::UsageUnavailable
                        },
                    )));
                }
                Balance::Platform(balance) => {
                    for (label, wallets) in [
                        (L10nKey::UsageNormalWallet, &balance.normal_wallets),
                        (L10nKey::UsageBonusWallet, &balance.bonus_wallets),
                    ] {
                        for wallet in wallets {
                            row = row.child(
                                h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(fs(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .text_size(fs(12.))
                                            .text_color(tk.k5)
                                            .child(t(label)),
                                    )
                                    .child(
                                        div()
                                            .text_size(fs(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(tk.fg)
                                            .child(format!(
                                                "{} {}",
                                                wallet.balance, wallet.currency
                                            )),
                                    ),
                            );
                        }
                    }
                }
                Balance::Provider(report) => {
                    if report.overdrawn == Some(true) {
                        row = row.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.danger)
                                .child(t(L10nKey::UsageOverdrawn)),
                        );
                    }
                    if report.expired == Some(true) {
                        row = row.child(
                            div()
                                .text_size(fs(12.))
                                .text_color(tk.k5)
                                .child(t(L10nKey::UsageUnavailable)),
                        );
                    }
                    for (pool_idx, pool) in report.pools.iter().enumerate() {
                        row = row.child(render_pool(id, pool_idx, pool, command_code, window, cx));
                    }
                    if let Some(error) = report.enhancement {
                        row = row.child(div().text_size(fs(12.)).text_color(tk.danger).child(
                            format!(
                                "{} · {}",
                                t(L10nKey::UsageEnhancementFailed),
                                error_text(error)
                            ),
                        ));
                    }
                }
            }
        } else {
            row = row.child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::UsageUnknown)),
            );
        }

        if let Some(error) = account.error {
            row = row.child(
                div()
                    .text_size(fs(12.))
                    .text_color(tk.danger)
                    .child(error_text(error)),
            );
        }

        let mut footer = h_flex()
            .id(SharedString::from(format!("usage-updated-{id}")))
            .test_support()
            .flex_wrap()
            .items_center()
            .min_w_0()
            .gap(fs(8.))
            .pt(fs(4.))
            .text_size(fs(11.5))
            .text_color(tk.k5);
        if let Some(snapshot) = &account.snapshot {
            let time = chrono::DateTime::from_timestamp(snapshot.updated_at as i64, 0)
                .map(|dt| {
                    dt.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S %:z")
                        .to_string()
                })
                .unwrap_or_else(|| snapshot.updated_at.to_string());
            footer = footer.child(format!("{} {time}", t(L10nKey::UsageUpdated)));
            if account.error.is_some() {
                footer = footer.child(t(L10nKey::UsageOldSnapshot));
            }
        } else {
            footer = footer.child(t(L10nKey::UsageUnknown));
        }
        if !enabled && !account.removing {
            footer = footer.child(div().flex_1()).child(
                Button::new(SharedString::from(format!("usage-enable-{id}")))
                    .ghost()
                    .small()
                    .label(t(L10nKey::UsageEnable))
                    .disabled(blocked)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(accs) = this.usage_accounts.as_mut() {
                            let _ = accs.set_enabled(id, true);
                        }
                        this.sync_usage_poll_task(cx);
                        cx.notify();
                    })),
            );
        }

        row.child(footer).into_any_element()
    }

    fn render_usage_provider(
        &self,
        provider: Provider,
        accounts: &[Account],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tk = Tk::of(cx);
        let mut cards = v_flex().gap(fs(8.)).w_full().min_w_0();
        let mut count = 0;
        for account in accounts.iter().filter(|a| a.provider == provider) {
            count += 1;
            cards = cards.child(self.render_usage_account(account, window, cx));
        }

        let mut section = v_flex()
            .id(SharedString::from(format!("usage-provider-{provider:?}")))
            .gap(fs(8.))
            .w_full()
            .min_w_0()
            .child(
                h_flex()
                    .items_center()
                    .gap(fs(8.))
                    .flex_wrap()
                    .child(
                        div()
                            .size(fs(20.))
                            .flex_none()
                            .rounded(fs(4.))
                            .bg(tk.fg)
                            .text_color(tk.page)
                            .text_size(fs(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(provider_monogram(provider)),
                    )
                    .child(
                        div()
                            .text_size(fs(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(tk.fg)
                            .child(provider.label()),
                    )
                    .child(
                        div()
                            .text_size(fs(12.))
                            .text_color(tk.k5)
                            .child(interface_label(provider, provider == Provider::DeepSeek)),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(SharedString::from(format!("usage-add-{provider:?}")))
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .label(t(L10nKey::UsageAdd))
                            .accessibility_label(format!(
                                "{} · {}",
                                t(L10nKey::UsageAdd),
                                provider.label()
                            ))
                            .disabled(self.page_usage.submitting)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_usage_edit(EditMode::Add(provider), window, cx);
                            })),
                    ),
            );

        if count == 0 {
            section = section.child(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .gap(fs(8.))
                    .rounded(fs(6.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .px(fs(12.))
                    .py(fs(8.))
                    .text_size(fs(12.))
                    .text_color(tk.k5)
                    .child(t(L10nKey::UsageProviderEmpty)),
            );
        } else {
            section = section.child(cards);
        }

        section.into_any_element()
    }

    #[inline(never)]
    pub(super) fn render_sec_usage(
        &mut self,
        _cfg: &lyrel_foundation::core::config::Config,
        _defaults: &lyrel_foundation::core::config::Config,
        _query_lower: &String,
        _only_modified: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        self.ensure_usage_loaded();
        self.sync_usage_poll_task(cx);

        let tk = Tk::of(cx);
        let (interval_secs, account_list) = self
            .usage_accounts
            .as_ref()
            .map(|a| (a.stored.interval_secs, a.stored.accounts.clone()))
            .unwrap_or((0, Vec::new()));

        let has_enabled = account_list.iter().any(|a| a.enabled && !a.removing);
        let refreshing = !self.page_usage.pending.is_empty() || account_list.iter().any(|a| a.busy);

        let entity = cx.entity().downgrade();
        let cadence_items = [0_u64, 60, 300]
            .into_iter()
            .map(|secs| {
                let ent = entity.clone();
                DropdownItem::new(cadence_label(secs), interval_secs == secs, move |_, cx| {
                    let _ = ent.update(cx, |this, cx| {
                        if let Some(accs) = this.usage_accounts.as_mut() {
                            let _ = accs.set_interval(secs);
                        }
                        this.sync_usage_poll_task(cx);
                        cx.notify();
                    });
                })
            })
            .collect();
        let cadence_dropdown = self.dropdown(
            "usage-cadence",
            cadence_label(interval_secs),
            cadence_items,
            cx,
        );

        let header = v_flex()
            .id("usage-header")
            .test_support()
            .w_full()
            .min_w_0()
            .flex_none()
            .pb(fs(16.))
            .child(
                h_flex()
                    .items_center()
                    .flex_wrap()
                    .gap(fs(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(fs(224.))
                            .text_size(fs(13.5))
                            .text_color(tk.k5)
                            .child(t(L10nKey::UsageSubtitle)),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .items_center()
                            .min_w_0()
                            .gap(fs(8.))
                            .child(cadence_dropdown)
                            .child(
                                kit::button(
                                    "usage-refresh-all",
                                    t(L10nKey::UsageRefreshAll),
                                    kit::BtnKind::Secondary,
                                )
                                .icon("icons/refresh-cw.svg")
                                .disabled(!has_enabled || refreshing)
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.refresh_all_usage_accounts(cx);
                                    },
                                )),
                            ),
                    ),
            );

        let mut sections = v_flex().gap(fs(20.)).min_w_0().pb(fs(16.));
        if let Some(edit_card) = self.render_usage_edit_card(cx) {
            sections = sections.child(edit_card);
        }

        for (title, caption, providers) in [
            (
                L10nKey::UsageCodingPlans,
                L10nKey::UsageCodingPlansCaption,
                &[Provider::Kimi, Provider::CommandCode, Provider::StepFun][..],
            ),
            (
                L10nKey::UsageApiAccounts,
                L10nKey::UsageApiAccountsCaption,
                &[Provider::DeepSeek, Provider::MiMo][..],
            ),
        ] {
            let mut group = v_flex()
                .gap(fs(14.))
                .min_w_0()
                .when(title == L10nKey::UsageApiAccounts, |group| {
                    group
                        .pt(fs(16.))
                        .border_t_1()
                        .border_color(cx.theme().border)
                })
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap(fs(8.))
                        .child(
                            div()
                                .text_size(fs(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(tk.k5)
                                .child(t(title)),
                        )
                        .child(
                            div()
                                .text_size(fs(11.5))
                                .text_color(tk.k5)
                                .child(t(caption)),
                        ),
                );
            for &provider in providers {
                group =
                    group.child(self.render_usage_provider(provider, &account_list, window, cx));
            }
            sections = sections.child(group);
        }

        let scroll_handle = self.page_usage.scroll.clone();
        let scroll = div()
            .id("usage-content")
            .test_support()
            .size_full()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&scroll_handle)
            .child(sections);

        v_flex()
            .id("usage-page")
            .relative()
            .size_full()
            .min_h_0()
            .min_w_0()
            .child(header)
            .child(lyrel_ui_base::scrollbar::with_vertical_scrollbar(
                "usage-scrollbar",
                scroll,
                &scroll_handle,
            ))
            .into_any_element()
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
