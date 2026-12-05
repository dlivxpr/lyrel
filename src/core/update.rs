use anyhow::{Context as _, Result};
use gpui_kit::http_client::{AsyncBody, HttpClient as _, HttpRequestExt as _, RedirectPolicy};
use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global, PromptLevel, Window, http_client};
use lyrel_core::daemon::install::AssetFetcher as _;
use reqwest_client::ReqwestClient;
use smol::future::FutureExt as _;
use smol::io::AsyncReadExt as _;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt};

const REPO: &str = "dlivxpr/lyrel";

pub const RELEASES_URL: &str = "https://github.com/dlivxpr/lyrel/releases/latest";
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// A terminal workbench is left open for weeks, so a launch-only check reaches
/// only the people who restart anyway — the ones who would have found the
/// update themselves.
const RECHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// How long "Later" silences one version for. It has to be a real delay rather
/// than the old behaviour (prompted once, then silent forever), or declining an
/// update once removes it from the user's world permanently.
const REMIND_LATER: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// Staging directories older than this belong to a run that died before its
/// updater could clean up — a download the user cancelled by quitting, or a
/// crash. On macOS they sit in /Applications, so nobody finds them by accident.
const STAGE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DownloadIntent {
    #[default]
    Stage,
    InstallNow,
    InstallOnLaunch,
}

// Cancelled workers may still be unwinding while a replacement starts.
// Only their cancellation token is shared; their progress is per attempt.
static DOWNLOAD_GENERATION: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct DownloadProgress {
    received: AtomicU64,
    total: AtomicU64,
    verifying: AtomicBool,
}

fn next_download_generation() -> u64 {
    DOWNLOAD_GENERATION.fetch_add(1, Ordering::Relaxed) + 1
}

fn download_is_current(generation: u64) -> bool {
    DOWNLOAD_GENERATION.load(Ordering::Relaxed) == generation
}

impl UpdateStatus {
    fn accepts_check(&self, generation: u64) -> bool {
        self.check_generation == generation
    }

    fn accepts_download(&self, generation: u64) -> bool {
        self.download_generation == generation
    }
}

fn check_is_current(cx: &App, generation: u64) -> bool {
    cx.try_global::<UpdateStatus>()
        .is_some_and(|status| status.accepts_check(generation))
}

const PROGRESS_TICK: Duration = Duration::from_millis(120);

#[cfg(target_os = "windows")]
use lyrel_updater::markers::{
    INNO_INSTALL_MARKER, INNO_INSTALL_MARKER_CONTENT, PORTABLE_BACKUP_INCOMPLETE,
    PORTABLE_BACKUP_PREFIX, PORTABLE_MARKER, PORTABLE_MARKER_CONTENT,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
    pub installable: bool,
    pub install_hint: Option<UpdateInstallHint>,
    /// Windows, all-users Inno layout: installable, but the install raises
    /// one UAC prompt (#504). The dialog says so up front — a prompt the
    /// user was told about is consent; one that appears uninvited is not.
    #[cfg(target_os = "windows")]
    pub needs_elevation: bool,
    asset: Option<ReleaseAsset>,
}

impl AvailableUpdate {
    /// Whether installing this package raises a UAC prompt. A method rather
    /// than the field so dialog code stays cross-platform: no other layout
    /// ever elevates.
    #[cfg(target_os = "windows")]
    fn needs_elevation(&self) -> bool {
        self.needs_elevation
    }

    #[cfg(not(target_os = "windows"))]
    fn needs_elevation(&self) -> bool {
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateInstallHint {
    #[cfg(target_os = "macos")]
    UnsupportedMacos,
    #[cfg(target_os = "windows")]
    UnsupportedWindows,
    #[cfg(target_os = "windows")]
    WindowsAllUsersInstall,
    MissingPackage(String),
    MissingChecksums,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading {
        received: u64,
        total: Option<u64>,
    },
    /// Hashing the package and running the updater's pre-flight checks. Split
    /// out from `Downloading` because it is the part with no progress to show,
    /// and a percentage frozen at 100 reads as a hang.
    Verifying,
    Installing,
    Failed(UpdateFailure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    Check(String),
    Prepare(String),
    Launch(String),
}

#[derive(Clone, Debug, Default)]
pub struct UpdateStatus {
    pub available: Option<AvailableUpdate>,
    pub phase: UpdatePhase,
    /// A package that is downloaded, verified and waiting. Mirrors what is on
    /// disk in `update.json` so the UI can offer "install now" without knowing
    /// where the staging directory is.
    pub ready: Option<PendingUpdate>,
    /// The last failure, carried across restarts. A failure that evaporates
    /// when the app closes is one the user can neither act on nor report.
    pub failure: Option<FailureRecord>,
    pub(crate) interrupted_install: Option<String>,
    check_generation: u64,
    download_generation: u64,
    download_intent: DownloadIntent,
}
impl Global for UpdateStatus {}

pub fn spawn_check(cx: &mut App) {
    // Surface interrupted replacement even with automatic checking turned off.
    #[cfg(target_os = "windows")]
    let finished_backups = reconcile_portable_backups(cx);
    #[cfg(not(target_os = "windows"))]
    let finished_backups: Vec<PathBuf> = Vec::new();
    // Before the config gate: a package staged by an earlier run, or a failure
    // from one, has to reach Settings whether or not checking is still on.
    hydrate_from_disk(cx);
    // Off the startup path: this can remove a 30 MB directory, and nothing
    // waits on the result.
    let keep = UpdateState::load().pending.map(|pending| pending.stage);
    cx.background_executor()
        .spawn(async move {
            for backup in finished_backups {
                log::info!(
                    "removing a completed update's leftover backup at {}",
                    backup.display()
                );
                let _ = std::fs::remove_dir_all(&backup);
            }
            #[cfg(target_os = "windows")]
            retire_conpty();
            sweep_orphaned_stages(keep)
        })
        .detach();
    if !cx.global::<Config>().check_for_updates {
        return;
    }
    spawn_check_inner(false, cx);
    spawn_recheck_loop(cx);
}

pub fn spawn_check_forced(cx: &mut App) {
    spawn_check_inner(true, cx);
}

/// Republishes what the last run left on disk. Without this the UI opens
/// claiming nothing is happening while a verified package sits in staging.
fn hydrate_from_disk(cx: &mut App) {
    let mut state = UpdateState::load();
    // A package for a version we are already running is finished business —
    // most often because it is the very update that just installed itself.
    if let Some(pending) = &state.pending
        && (!pending.is_usable() || !is_update_available(&pending.version, current_version()))
    {
        let stage = pending.stage.clone();
        state.pending = None;
        state.save();
        let _ = std::fs::remove_dir_all(stage);
    }
    let (ready, failure) = (state.pending.clone(), state.last_failure.clone());
    update_status(cx, |status| {
        status.ready = ready;
        status.failure = failure;
    });
}

fn spawn_recheck_loop(cx: &mut App) {
    // No exit condition: the task is dropped with the executor when the app
    // shuts down, and the config is re-read each time so switching checking off
    // takes effect without tearing the loop down.
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(RECHECK_INTERVAL).await;
            cx.update(|cx| {
                if cx.global::<Config>().check_for_updates {
                    spawn_check_inner(false, cx);
                }
            });
        }
    })
    .detach();
}

fn spawn_check_inner(report_failure: bool, cx: &mut App) {
    if is_busy(cx) {
        return;
    }
    let mut generation = 0;
    update_status(cx, |status| {
        status.phase = UpdatePhase::Checking;
        status.check_generation += 1;
        generation = status.check_generation;
    });

    let manual_proxy = cx.global::<Config>().http_proxy.clone();
    let auto_download = cx.global::<Config>().auto_download_updates;

    cx.spawn(async move |cx| {
        let current = current_version();
        let (release, version) = match fetch_latest_release(manual_proxy)
            .or(async {
                cx.background_executor().timer(CHECK_TIMEOUT).await;
                Err(anyhow::anyhow!("timed out after {CHECK_TIMEOUT:?}"))
            })
            .await
        {
            Ok(v) => v,
            Err(e) => {
                log::debug!("update check skipped: {e:#}");
                let detail = format!("{e:#}");
                cx.update(|cx| {
                    if check_is_current(cx, generation) {
                        update_status(cx, |status| {
                            status.phase = if report_failure {
                                UpdatePhase::Failed(UpdateFailure::Check(detail))
                            } else {
                                UpdatePhase::Idle
                            };
                        });
                    }
                });
                return;
            }
        };

        if !is_update_available(&version, current) {
            log::debug!("update check: up to date ({version}, running {current})");
            cx.update(|cx| {
                if check_is_current(cx, generation) {
                    update_status(cx, |status| {
                        status.available = None;
                        status.phase = UpdatePhase::UpToDate;
                    });
                }
            });
            return;
        }

        let selection = select_release_asset(&version, &release.assets);
        let available = AvailableUpdate {
            version: version.clone(),
            installable: selection.asset.is_some(),
            install_hint: selection.reason,
            #[cfg(target_os = "windows")]
            needs_elevation: selection.needs_elevation,
            asset: selection.asset,
        };
        log::info!("update available: {version} (running {current})");

        let accepted = cx.update(|cx| {
            if !check_is_current(cx, generation) {
                return false;
            }
            update_status(cx, |status| {
                status.available = Some(available.clone());
                status.phase = UpdatePhase::Idle;
            });
            true
        });
        if !accepted {
            return;
        }

        let state = UpdateState::load();
        // Fetch while the prompt is up rather than after it: the answer people
        // give depends on how long the work sounds, and by the time they have
        // read the dialog the package is usually already there.
        let staged = state.pending.as_ref().is_some_and(|p| p.version == version);
        if auto_download && available.installable && !staged {
            cx.update(|cx| spawn_download(available.clone(), DownloadIntent::Stage, cx));
        }

        if !should_prompt(&state, &version) {
            return;
        }
        let Some(window) = wait_for_window(cx).await else {
            return;
        };
        cx.update(|cx| {
            if !check_is_current(cx, generation) || !should_prompt(&UpdateState::load(), &version) {
                return;
            }
            if window
                .update(cx, |_root, window, cx| {
                    prompt_update(&available, generation, window, cx)
                })
                .is_ok()
            {
                let mut state = UpdateState::load();
                state.last_prompted = Some(version);
                state.remind_after = None;
                state.save();
            }
        });
    })
    .detach();
}

/// Whether this version has earned another interruption.
///
/// The rule this replaces was "prompted once, never again", which meant a
/// failed install — or a mis-click — retired the version permanently and left
/// Settings as the only place it still existed.
fn should_prompt(state: &UpdateState, version: &str) -> bool {
    if state.last_prompted.as_deref() != Some(version) {
        return true;
    }
    // Same version we already asked about: only once "Later" has expired.
    state.remind_after.is_some_and(|due| now_secs() >= due)
}

fn is_busy(cx: &App) -> bool {
    cx.try_global::<UpdateStatus>().is_some_and(|status| {
        matches!(
            status.phase,
            UpdatePhase::Checking
                | UpdatePhase::Downloading { .. }
                | UpdatePhase::Verifying
                | UpdatePhase::Installing
        )
    })
}

fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

fn update_status(cx: &mut App, edit: impl FnOnce(&mut UpdateStatus)) {
    let mut status = cx.try_global::<UpdateStatus>().cloned().unwrap_or_default();
    edit(&mut status);
    cx.set_global(status);
    cx.refresh_windows();
}

async fn wait_for_window(cx: &mut AsyncApp) -> Option<AnyWindowHandle> {
    for _ in 0..50 {
        if let Some(handle) = cx.update(|cx| cx.windows().first().copied()) {
            return Some(handle);
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    None
}

/// Target desktop platform whose session consequence the pre-install update
/// prompt describes (#566).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum UpdatePromptPlatform {
    Windows,
    MacOs,
}

impl UpdatePromptPlatform {
    pub(crate) const CURRENT: Self = if cfg!(target_os = "windows") {
        Self::Windows
    } else {
        Self::MacOs
    };
}

/// Pure, platform-accurate pre-install update prompt content.
#[derive(Debug)]
pub(crate) struct UpdatePromptContent {
    pub(crate) title: String,
    pub(crate) detail: String,
    pub(crate) buttons: Vec<gpui_kit::PromptButton>,
    pub(crate) offered_next_launch: bool,
}

pub(crate) fn build_update_prompt_content(
    platform: UpdatePromptPlatform,
    update: &AvailableUpdate,
    offer_next_launch: bool,
) -> UpdatePromptContent {
    let hint = update
        .install_hint
        .as_ref()
        .map(localized_update_install_hint);
    let detail = if update.installable {
        // Windows cannot replace a running daemon's image, so its install path
        // stops the background service and ends running processes. macOS keeps
        // sessions alive when the protocol is compatible, and asks whether to
        // keep or restart the server when incompatible (#566).
        let detail_key = match platform {
            UpdatePromptPlatform::Windows => L10nKey::UpdateDialogDetailWindows,
            UpdatePromptPlatform::MacOs => L10nKey::UpdateDialogDetail,
        };
        let base = t_fmt(
            detail_key,
            &[
                ("version", update.version.as_str()),
                ("current", current_version()),
            ],
        );
        // The elevation warning outranks any other note: it is the one thing
        // the user must know *before* the app quits, because the next thing
        // they see is a UAC prompt (#504).
        if update.needs_elevation() {
            format!("{base} {}", t(L10nKey::UpdateDialogNeedsElevation))
        } else {
            match hint.as_deref() {
                Some(note) => format!("{base} {note}"),
                None => base,
            }
        }
    } else {
        t_fmt(
            L10nKey::UpdateDialogDetailManual,
            &[
                ("version", update.version.as_str()),
                ("current", current_version()),
                (
                    "hint",
                    hint.as_deref()
                        .unwrap_or_else(|| t(L10nKey::UpdateDialogCannotSelfUpdate)),
                ),
            ],
        )
    };
    let offered_next_launch = offer_next_launch && update.installable && !update.needs_elevation();
    // "Later" is the cancel answer: it takes Escape, and a closed window or a
    // dropped channel falls through to it too, so the outcome nobody chose is
    // always the one that changes nothing.
    let buttons: Vec<gpui_kit::PromptButton> = if update.installable {
        let mut buttons = vec![gpui_kit::PromptButton::ok(t(
            L10nKey::SettingsUpdateInstallNow,
        ))];
        // An unattended next-launch install is a promise an elevation-needing
        // package cannot keep: nobody is there to answer UAC before the first
        // window (#504). The only honest offer is "now".
        if offered_next_launch {
            buttons.push(gpui_kit::PromptButton::ok(t(
                L10nKey::UpdateDialogNextLaunch,
            )));
        }
        buttons.push(gpui_kit::PromptButton::cancel(t(
            L10nKey::UpdateDialogLater,
        )));
        buttons
    } else {
        vec![
            gpui_kit::PromptButton::ok(t(L10nKey::SettingsUpdateViewRelease)),
            gpui_kit::PromptButton::cancel(t(L10nKey::UpdateDialogLater)),
        ]
    };
    UpdatePromptContent {
        title: t(L10nKey::UpdateDialogTitle).to_string(),
        detail,
        buttons,
        offered_next_launch,
    }
}

pub(crate) fn prompt_update(
    update: &AvailableUpdate,
    generation: u64,
    window: &mut Window,
    cx: &mut App,
) {
    let content = build_update_prompt_content(UpdatePromptPlatform::CURRENT, update, true);
    let answer = window.prompt(
        PromptLevel::Info,
        &content.title,
        Some(&content.detail),
        &content.buttons,
        cx,
    );
    let update = update.clone();
    let offered_next_launch = content.offered_next_launch;
    cx.spawn(async move |cx| {
        let installable = update.installable;
        let answer = answer.await;
        cx.update(|cx| {
            if !check_is_current(cx, generation) {
                return;
            }
            match answer {
                Ok(0) if installable => install_offer(update, cx),
                Ok(0) => open_releases_page(),
                Ok(1) if offered_next_launch => stage_for_next_launch(update, cx),
                _ => remind_later(),
            }
        });
    })
    .detach();
}

/// Shows the platform-accurate pre-install confirmation prompt before
/// installing an available or staged update from Settings (#566).
///
/// Postponing (`Later`, Escape, or closing the window) never installs or
/// restarts. Non-installable updates open the release page directly.
pub fn confirm_install_available(window: &mut Window, cx: &mut App) {
    let status = cx.try_global::<UpdateStatus>().cloned().unwrap_or_default();
    let offer = if let Some(pending) = status
        .ready
        .as_ref()
        .filter(|p| p.is_usable() && is_update_available(&p.version, current_version()))
    {
        AvailableUpdate {
            version: pending.version.clone(),
            installable: true,
            install_hint: None,
            #[cfg(target_os = "windows")]
            needs_elevation: pending.needs_elevation,
            asset: None,
        }
    } else if let Some(update) = status.available.clone() {
        if !update.installable {
            open_releases_page();
            return;
        }
        update
    } else {
        return;
    };
    let content = build_update_prompt_content(UpdatePromptPlatform::CURRENT, &offer, false);
    let answer = window.prompt(
        PromptLevel::Info,
        &content.title,
        Some(&content.detail),
        &content.buttons,
        cx,
    );
    cx.spawn(async move |cx| {
        if matches!(answer.await, Ok(0)) {
            cx.update(install_available);
        }
    })
    .detach();
}

/// Pushes this version's next prompt out by `REMIND_LATER` instead of retiring
/// it. Any background download already under way is left alone: the package
/// being ready costs nothing and turns the next prompt into one keystroke.
fn remind_later() {
    let mut state = UpdateState::load();
    state.remind_after = Some(now_secs() + REMIND_LATER.as_secs());
    state.save();
}

/// Abandons the transfer. The staging directory is removed by the download
/// thread as it unwinds, so nothing is left to collect.
pub fn cancel_download(cx: &mut App) {
    if !cx.try_global::<UpdateStatus>().is_some_and(|status| {
        matches!(
            status.phase,
            UpdatePhase::Downloading { .. } | UpdatePhase::Verifying
        )
    }) {
        return;
    }
    let generation = next_download_generation();
    update_status(cx, |status| {
        status.download_generation = generation;
        status.download_intent = DownloadIntent::Stage;
        status.phase = UpdatePhase::Idle;
    });
}

/// Install as soon as there is something to install: now if the package is
/// already staged, otherwise when the download in flight finishes.
pub fn install_available(cx: &mut App) {
    let status = cx.try_global::<UpdateStatus>().cloned().unwrap_or_default();
    if let Some(pending) = status.ready.clone()
        && pending.is_usable()
        && is_update_available(&pending.version, current_version())
    {
        launch_pending(pending, cx);
        return;
    }
    let Some(update) = status.available.clone() else {
        return;
    };
    if !update.installable {
        open_releases_page();
        return;
    }
    install_offer(update, cx);
}

fn install_offer(update: AvailableUpdate, cx: &mut App) {
    if let Some(pending) = cx
        .try_global::<UpdateStatus>()
        .and_then(|status| status.ready.as_ref())
        .filter(|pending| pending.version == update.version && pending.is_usable())
        .cloned()
    {
        launch_pending(pending, cx);
    } else {
        spawn_download(update, DownloadIntent::InstallNow, cx);
    }
}

/// Have the package waiting, and let the next launch apply it unattended. This
/// is the option that costs the user nothing: no interrupted work now, and no
/// decision to make later either.
pub fn stage_for_next_launch(update: AvailableUpdate, cx: &mut App) {
    #[cfg(target_os = "windows")]
    if update.needs_elevation {
        // "Next launch" promises an unattended install, which an
        // elevation-needing package cannot keep — there is nobody to answer a
        // UAC prompt before the first window exists (#504). Offer the one
        // path that works instead: install now, with the user present.
        install_available(cx);
        return;
    }
    let status = cx.try_global::<UpdateStatus>().cloned().unwrap_or_default();
    if matches!(status.phase, UpdatePhase::Installing) {
        return;
    }
    if let Some(pending) = status
        .ready
        .clone()
        .filter(|pending| pending.version == update.version && pending.is_usable())
    {
        arm_pending(pending, cx);
        return;
    }
    spawn_download(update, DownloadIntent::InstallOnLaunch, cx);
}

/// Marks an already-staged package for unattended install at next launch.
fn arm_pending(mut pending: PendingUpdate, cx: &mut App) {
    pending.apply_on_launch = true;
    let mut state = UpdateState::load();
    state.pending = Some(pending.clone());
    state.save();
    update_status(cx, |status| status.ready = Some(pending));
}

/// Throws away a staged package and its staging directory.
pub fn discard_pending(cx: &mut App) {
    let mut state = UpdateState::load();
    if let Some(pending) = state.pending.take() {
        let _ = std::fs::remove_dir_all(&pending.stage);
    }
    state.save();
    update_status(cx, |status| status.ready = None);
}

/// Clears the recorded failure once the user has seen it.
pub fn dismiss_failure(cx: &mut App) {
    let mut state = UpdateState::load();
    state.last_failure = None;
    state.save();
    update_status(cx, |status| {
        status.failure = None;
        if matches!(status.phase, UpdatePhase::Failed(_)) {
            status.phase = UpdatePhase::Idle;
        }
    });
}

fn spawn_download(update: AvailableUpdate, intent: DownloadIntent, cx: &mut App) {
    if let Some(status) = cx.try_global::<UpdateStatus>() {
        match status.phase {
            UpdatePhase::Installing => return,
            UpdatePhase::Downloading { .. } | UpdatePhase::Verifying => {
                if intent != DownloadIntent::Stage
                    && status
                        .available
                        .as_ref()
                        .is_some_and(|active| active.version == update.version)
                {
                    update_status(cx, |status| status.download_intent = intent);
                }
                return;
            }
            _ => {}
        }
    }
    let Some(asset) = update.asset.clone() else {
        open_releases_page();
        return;
    };
    let generation = next_download_generation();
    let progress = std::sync::Arc::new(DownloadProgress::default());
    update_status(cx, |status| {
        status.download_generation = generation;
        status.download_intent = intent;
        status.check_generation += u64::from(matches!(status.phase, UpdatePhase::Checking));
        status.available = Some(update.clone());
        status.failure = None;
        status.phase = UpdatePhase::Downloading {
            received: 0,
            total: None,
        };
    });
    spawn_progress_pump(cx, generation, progress.clone());

    let version = update.version.clone();
    let task = cx.background_executor().spawn(smol::unblock(move || {
        prepare_update(&version, &asset, generation, &progress)
    }));

    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let Some(intent) = cx
                .try_global::<UpdateStatus>()
                .filter(|status| status.accepts_download(generation))
                .map(|status| status.download_intent)
            else {
                if let Ok(prepared) = result {
                    cleanup_download_stage(cx, prepared.stage);
                }
                return;
            };
            let prepared = match result {
                Ok(prepared) => prepared,
                Err(error) => {
                    let detail = format!("{error:#}");
                    log::error!("update failed: {detail}");
                    record_failure(&update.version, &detail, cx);
                    update_status(cx, |status| {
                        status.phase = UpdatePhase::Failed(UpdateFailure::Prepare(detail));
                    });
                    return;
                }
            };
            let pending =
                prepared.into_pending(update.version, intent == DownloadIntent::InstallOnLaunch);
            let mut state = UpdateState::load();
            state.pending = Some(pending.clone());
            state.last_failure = None;
            state.save();
            update_status(cx, |status| {
                status.ready = Some(pending.clone());
                status.failure = None;
                status.phase = UpdatePhase::Idle;
            });
            if intent == DownloadIntent::InstallNow {
                launch_pending(pending, cx);
            }
        });
    })
    .detach();
}

/// Samples the download counters into the global the UI renders from. Stops as
/// soon as the phase leaves the transfer, so a finished, cancelled or failed
/// download does not leave a timer running.
fn spawn_progress_pump(cx: &mut App, generation: u64, progress: std::sync::Arc<DownloadProgress>) {
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(PROGRESS_TICK).await;
            let live = cx.update(|cx| {
                let Some(status) = cx.try_global::<UpdateStatus>() else {
                    return false;
                };
                if !status.accepts_download(generation)
                    || !matches!(
                        status.phase,
                        UpdatePhase::Downloading { .. } | UpdatePhase::Verifying
                    )
                {
                    return false;
                }
                let phase = if progress.verifying.load(Ordering::Relaxed) {
                    UpdatePhase::Verifying
                } else {
                    let total = progress.total.load(Ordering::Relaxed);
                    UpdatePhase::Downloading {
                        received: progress.received.load(Ordering::Relaxed),
                        total: (total > 0).then_some(total),
                    }
                };
                if status.phase != phase {
                    update_status(cx, |status| status.phase = phase);
                }
                true
            });
            if !live {
                return;
            }
        }
    })
    .detach();
}

fn cleanup_download_stage(cx: &App, stage: PathBuf) {
    cx.background_executor()
        .spawn(smol::unblock(move || {
            if let Err(error) = std::fs::remove_dir_all(&stage) {
                log::warn!(
                    "removing abandoned update stage {}: {error}",
                    stage.display()
                );
            }
        }))
        .detach();
}

fn launch_pending(pending: PendingUpdate, cx: &mut App) {
    if cx
        .try_global::<UpdateStatus>()
        .is_some_and(|status| matches!(status.phase, UpdatePhase::Installing))
    {
        return;
    }
    let download_generation = next_download_generation();
    update_status(cx, |status| {
        status.check_generation += 1;
        status.download_generation = download_generation;
        status.phase = UpdatePhase::Installing;
    });
    #[cfg(target_os = "windows")]
    if pending.needs_elevation {
        return launch_pending_elevated(pending, cx);
    }
    match pending.launch() {
        Ok(()) => {
            // The updater owns the staging directory from here. Forgetting it
            // now is what stops a relaunch from trying to install it twice.
            let mut state = UpdateState::load();
            state.pending = None;
            state.last_prompted = None;
            state.save();
            cx.quit();
        }
        Err(error) => {
            let detail = format!("{error:#}");
            log::error!("could not start the installer: {detail}");
            record_failure(&pending.version, &detail, cx);
            update_status(cx, |status| {
                status.phase = UpdatePhase::Failed(UpdateFailure::Launch(detail));
            });
        }
    }
}

/// Starts the elevated install chain (#504): a de-elevated watcher that will
/// relaunch the app, then a single UAC prompt covering the two privileged
/// stages.
///
/// Success looks exactly like a plain install from here — this process quits
/// and the watcher, not the GUI, owns the relaunch. Declining the UAC prompt
/// is not a failure: nothing ever ran elevated, nothing needs recording, and
/// the staged package is still usable, so the plan stays put and the app
/// stays up. Settings still shows it as ready to install.
#[cfg(target_os = "windows")]
fn launch_pending_elevated(pending: PendingUpdate, cx: &mut App) {
    // ShellExecuteEx cannot run on the UI thread: raising the UAC prompt
    // pumps this thread's message loop (the shell broadcasts change
    // notifications through the window), which re-enters gpui while its App
    // is borrowed and aborts the process on a RefCell double-borrow. The
    // whole launch — watcher spawn included, so the pairing stays atomic —
    // runs on a background thread; only the bookkeeping comes back.
    let launch = cx.background_executor().spawn(smol::unblock(move || {
        let version = pending.version.clone();
        (pending.launch_elevated(), version)
    }));
    cx.spawn(async move |cx| {
        let (result, version) = launch.await;
        cx.update(|cx| match result {
            Ok(ElevationStart::Started) => {
                // The watcher owns the staging directory from here. Forgetting
                // it now is what stops a relaunch from trying to install it
                // twice.
                let mut state = UpdateState::load();
                state.pending = None;
                state.last_prompted = None;
                state.save();
                cx.quit();
            }
            Ok(ElevationStart::Declined) => {
                log::info!(
                    "administrator approval for the {version} update was declined; \
                     the package stays staged"
                );
                update_status(cx, |status| status.phase = UpdatePhase::Idle);
            }
            Err(error) => {
                let detail = format!("{error:#}");
                log::error!("could not start the elevated install: {detail}");
                record_failure(&version, &detail, cx);
                update_status(cx, |status| {
                    status.phase = UpdatePhase::Failed(UpdateFailure::Launch(detail));
                });
            }
        })
    })
    .detach();
}

/// Records a failure where the user can still find it tomorrow, and lets the
/// version prompt again.
///
/// The old code wrote `last_prompted` the moment a dialog appeared and never
/// looked back, so an install that failed a second later took the version with
/// it: never prompted again, and the only trace was a phase that died with the
/// process.
fn record_failure(version: &str, detail: &str, cx: &mut App) {
    let record = FailureRecord {
        version: version.to_string(),
        detail: detail.to_string(),
        installed: false,
    };
    let mut state = UpdateState::load();
    state.last_failure = Some(record.clone());
    if state.last_prompted.as_deref() == Some(version) {
        state.last_prompted = None;
        state.remind_after = None;
    }
    state.save();
    update_status(cx, |status| status.failure = Some(record));
}

/// Opens the stable release page, including for installations updated by hand.
pub fn open_releases_page() {
    open_url(RELEASES_URL);
}

pub fn open_url(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(opener).arg(url).spawn() {
        log::warn!("failed to open {url}: {e}");
    }
}

/// Installs a package the user asked to have applied at the next launch, and
/// reports whether this process should now get out of the way.
///
/// This is what makes "Install on Next Launch" worth offering: the user never
/// waits for a download and never answers a second question — they quit lyrel
/// one evening and start a new version the next morning.
///
/// Must run before the daemon is contacted and before any window exists.
/// Spawning a daemon this process is about to abandon costs a restart, and a
/// window that appears and vanishes reads as a crash.
///
/// Every failure path clears the plan and returns `false`. An update that
/// cannot be applied must never become an app that will not start.
pub fn apply_pending_at_launch() -> bool {
    let mut state = UpdateState::load();
    let Some(pending) = state.pending.clone() else {
        return false;
    };
    if !pending.apply_on_launch {
        return false;
    }
    if !pending.is_usable() || !is_update_available(&pending.version, current_version()) {
        log::info!(
            "discarding the staged {} update: no longer applicable to {}",
            pending.version,
            current_version()
        );
        state.pending = None;
        state.save();
        let _ = std::fs::remove_dir_all(&pending.stage);
        return false;
    }

    #[cfg(target_os = "windows")]
    if pending.needs_elevation {
        // An unattended start has nobody to approve a UAC prompt, and raising
        // one before the first window — unsigned path and all — reads as
        // malware. The plan stays staged; once the app is up, Settings offers
        // the install with the window behind it (#504).
        log::info!(
            "the staged {} update needs administrator approval; leaving it for an interactive install",
            pending.version
        );
        return false;
    }

    log::info!(
        "applying the staged {} update before startup",
        pending.version
    );
    // Cleared before the handover rather than after: the updater takes the
    // staging directory with it, so a plan left on disk would be retried at the
    // next launch against a directory that no longer exists.
    state.pending = None;
    state.last_prompted = None;
    state.remind_after = None;
    state.save();

    match pending.launch() {
        Ok(()) => true,
        Err(error) => {
            let detail = format!("{error:#}");
            log::error!("could not apply the staged update: {detail}");
            let mut state = UpdateState::load();
            state.last_failure = Some(FailureRecord {
                version: pending.version.clone(),
                detail,
                installed: false,
            });
            state.save();
            false
        }
    }
}

/// Reconciles the previous install attempt and persisted update state with
/// the version actually running, including launches after a manual install.
///
/// This is what a failed install used to lack (#540): the GUI quits as soon
/// as the helper is spawned, so without the outcome file a failure lived only
/// in `update.log` — and because launching the helper had already cleared the
/// prompt state, the next check simply offered the same version again. Runs
/// before any window exists; `spawn_check`'s hydration carries the result
/// into Settings.
pub fn absorb_update_outcome_at_launch() {
    let mut state = UpdateState::load();
    let current = current_version();
    let mut changed = false;
    if state.last_failure.as_ref().is_some_and(|failure| {
        !is_update_available(&failure.version, current)
            && !(failure.installed && same_update_version(&failure.version, current))
    }) {
        state.last_failure = None;
        changed = true;
    }
    if state
        .last_prompted
        .as_ref()
        .is_some_and(|version| !is_update_available(version, current))
    {
        state.last_prompted = None;
        state.remind_after = None;
        changed = true;
    }

    if let Some(path) = update_outcome_path() {
        match lyrel_updater::outcome::read_outcome(&path) {
            Ok(None) => (),
            Ok(Some(outcome)) => {
                let installed = same_update_version(&outcome.version, current);
                if outcome.ok {
                    if installed {
                        if state
                            .last_failure
                            .as_ref()
                            .is_some_and(|failure| same_update_version(&failure.version, current))
                        {
                            state.last_failure = None;
                            changed = true;
                        }
                        log::info!("the update to {} completed", outcome.version);
                    } else {
                        log::warn!(
                            "the updater reported installing {} but this is {current}; ignoring the stale outcome",
                            outcome.version
                        );
                    }
                } else if is_update_available(&outcome.version, current)
                    || (installed
                        && state
                            .last_failure
                            .as_ref()
                            .is_none_or(|failure| !is_update_available(&failure.version, current)))
                {
                    let detail = outcome.detail.unwrap_or_else(|| {
                        "the update failed without recording a reason".to_string()
                    });
                    log::error!("the update to {} failed: {detail}", outcome.version);
                    state.last_failure = Some(FailureRecord {
                        version: outcome.version.clone(),
                        detail,
                        installed,
                    });
                    if !installed {
                        // Offer retry in Settings without prompting again at every launch (#540).
                        state.last_prompted = Some(outcome.version);
                        state.remind_after = Some(now_secs() + REMIND_LATER.as_secs());
                    }
                    changed = true;
                }
                if !changed || state.save() {
                    let _ = std::fs::remove_file(&path);
                }
                return;
            }
            Err(error) => {
                log::warn!(
                    "the update result at {} could not be read: {error}",
                    path.display()
                );
                let _ = std::fs::remove_file(&path);
            }
        }
    }
    if changed {
        state.save();
    }
}

/// Removes staging directories belonging to a run that died before its updater
/// could clean up — quitting mid-download is the usual cause.
///
/// Worth doing: on macOS staging is created beside the app bundle, which is
/// normally /Applications, and a hidden 30 MB directory there is one nobody
/// finds on purpose. The live plan's own directory is kept however old it is.
fn sweep_orphaned_stages(keep: Option<PathBuf>) {
    for root in stage_roots() {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if keep.as_deref() == Some(path.as_path()) {
                continue;
            }
            if !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_stage_name)
            {
                continue;
            }
            let expired = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age > STAGE_TTL);
            if expired {
                log::info!("removing orphaned update staging at {}", path.display());
                let _ = std::fs::remove_dir_all(&path);
            }
        }
    }
}

/// Staging lives beside the macOS bundle (atomic replacement needs the same
/// volume) and in the per-user temp directory on Windows.
// The `return`s are what let one cfg block win per platform; clippy sees only
// the surviving one and reads it as redundant.
#[allow(clippy::needless_return)]
fn stage_roots() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        return current_macos_app_bundle()
            .and_then(|app| app.parent().map(Path::to_path_buf))
            .into_iter()
            .collect();
    }
    #[cfg(target_os = "windows")]
    {
        return vec![std::env::temp_dir()];
    }
}

/// The prefixes `update_staging_dir` and `system_update_staging_dir` hand to
/// `tempfile`.
fn is_stage_name(name: &str) -> bool {
    name.starts_with(".lyrel-update-") || name.starts_with("lyrel-update-")
}

/// Deals with `.lyrel-update-backup-*` directories a previous portable update
/// left in the installation.
///
/// A completed backup is swept in the background. Active and interrupted
/// replacements keep their backups, and only the latter need a warning.
#[cfg(target_os = "windows")]
fn reconcile_portable_backups(cx: &mut App) -> Vec<PathBuf> {
    let Some(WindowsUpdateLayout::Portable(dir)) = current_windows_update_layout() else {
        return Vec::new();
    };
    let (interrupted, finished, _) = scan_portable_backups(&dir);
    let detail = (!interrupted.is_empty()).then(|| {
        let preserved = interrupted
            .iter()
            .map(|backup| backup.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        log::warn!("interrupted portable update, recovery files: {preserved}");
        t_fmt(
            L10nKey::SettingsUpdateInterruptedDetail,
            &[("backups", &preserved)],
        )
    });
    update_status(cx, |status| status.interrupted_install = detail);
    finished
}

/// Remove retired desktop runtimes without modifying the active pin, following
/// junctions, or touching a backup that may still be needed for rollback.
#[cfg(target_os = "windows")]
pub(crate) fn retire_conpty() {
    use std::fs;
    use std::os::windows::fs::MetadataExt as _;

    fn regular_metadata(path: &Path) -> Option<std::fs::Metadata> {
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        fs::symlink_metadata(path)
            .ok()
            .filter(|metadata| metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
    }

    fn missing(path: &Path) -> bool {
        fs::symlink_metadata(path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    }

    fn version(path: &Path) -> Option<(u32, u32, u32)> {
        let mut parts = path.file_name()?.to_str()?.split('.');
        let mut component = || {
            let part = parts.next()?;
            if !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            part.parse::<u32>().ok()
        };
        let version = (component()?, component()?, component()?);
        parts.next().is_none().then_some(version)
    }

    let Some(layout) = current_windows_update_layout() else {
        return;
    };
    let install_dir = layout.directory();
    let active = lyrel_core::conpty_files::runtime_directory(install_dir);
    let runtime_root = active.parent().expect("versioned ConPTY directory");
    let Some(active_version) = version(&active) else {
        return;
    };
    const FILES: [&str; 3] = ["conpty.dll", "OpenConsole.exe", "LICENSE-ConPTY.txt"];
    if ![runtime_root, active.as_path()]
        .into_iter()
        .all(|path| regular_metadata(path).is_some_and(|metadata| metadata.is_dir()))
        || !FILES.iter().all(|name| {
            regular_metadata(&active.join(name)).is_some_and(|metadata| metadata.is_file())
        })
        || matches!(layout, WindowsUpdateLayout::Portable(_)) && {
            let (interrupted, _, active) = scan_portable_backups(install_dir);
            active || !interrupted.is_empty()
        }
    {
        return;
    }

    // Renaming removes the old basename from PATH even while an external
    // process maps the image. A deny-delete handle postpones the retry.
    let legacy = install_dir.join(FILES[0]);
    let retired = install_dir.join(".lyrel-retired-conpty");
    let _ = fs::remove_file(&retired);
    if missing(&retired)
        && regular_metadata(&legacy).is_some_and(|metadata| metadata.is_file())
        && fs::rename(&legacy, &retired).is_ok()
    {
        let _ = fs::remove_file(&retired);
    }
    // A process still mapping the renamed DLL may create another console.
    if missing(&legacy) && missing(&retired) {
        for name in &FILES[1..] {
            let _ = fs::remove_file(install_dir.join(name));
        }
    }

    let Ok(entries) = fs::read_dir(runtime_root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if version(&path).is_none_or(|candidate| candidate >= active_version)
            || !regular_metadata(&path).is_some_and(|metadata| metadata.is_dir())
        {
            continue;
        }
        // Leave a mapped DLL and its companions together for the next run.
        if fs::remove_file(path.join(FILES[0]))
            .is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound)
        {
            continue;
        }
        for name in &FILES[1..] {
            let _ = fs::remove_file(path.join(name));
        }
        let _ = fs::remove_dir(path);
    }
}

/// An open backup marker can be inspected independently of the GUI or daemon.
#[cfg(target_os = "windows")]
fn scan_portable_backups(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>, bool) {
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

    let mut interrupted = Vec::new();
    let mut finished = Vec::new();
    let mut active = false;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (interrupted, finished, active);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let named = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(PORTABLE_BACKUP_PREFIX));
        if !named || !path.is_dir() {
            continue;
        }
        match std::fs::File::open(path.join(PORTABLE_BACKUP_INCOMPLETE)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => finished.push(path),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                active = true;
            }
            _ => interrupted.push(path),
        }
    }
    (interrupted, finished, active)
}

pub(crate) fn localized_update_phase(phase: &UpdatePhase) -> Option<String> {
    match phase {
        UpdatePhase::Idle => None,
        UpdatePhase::Checking => Some(t(L10nKey::SettingsUpdateChecking).to_string()),
        UpdatePhase::UpToDate => Some(t(L10nKey::SettingsUpdateUpToDate).to_string()),
        UpdatePhase::Downloading { received, total } => Some(match total {
            // A percentage needs both ends; GitHub occasionally serves the
            // asset without a usable content-length, and "42%" of an unknown
            // whole is worse than an honest byte count.
            Some(total) if *total > 0 => t_fmt(
                L10nKey::SettingsUpdateDownloadingPercent,
                &[
                    (
                        "percent",
                        &(received.saturating_mul(100) / total).min(100).to_string(),
                    ),
                    ("size", &human_bytes(*total)),
                ],
            ),
            _ => t_fmt(
                L10nKey::SettingsUpdateDownloadingBytes,
                &[("received", &human_bytes(*received))],
            ),
        }),
        UpdatePhase::Verifying => Some(t(L10nKey::SettingsUpdateVerifying).to_string()),
        UpdatePhase::Installing => Some(t(L10nKey::SettingsUpdateInstalling).to_string()),
        UpdatePhase::Failed(failure) => {
            let (key, error) = match failure {
                UpdateFailure::Check(error) => (L10nKey::SettingsUpdateCheckFailed, error),
                UpdateFailure::Prepare(error) => (L10nKey::SettingsUpdatePrepareFailed, error),
                UpdateFailure::Launch(error) => (L10nKey::SettingsUpdateLaunchFailed, error),
            };
            Some(t_fmt(key, &[("error", error)]))
        }
    }
}

pub(crate) fn localized_update_install_hint(hint: &UpdateInstallHint) -> String {
    match hint {
        #[cfg(target_os = "macos")]
        UpdateInstallHint::UnsupportedMacos => {
            t(L10nKey::SettingsUpdateUnsupportedMacos).to_string()
        }
        #[cfg(target_os = "windows")]
        UpdateInstallHint::UnsupportedWindows => {
            t(L10nKey::SettingsUpdateUnsupportedWindows).to_string()
        }
        #[cfg(target_os = "windows")]
        UpdateInstallHint::WindowsAllUsersInstall => {
            t(L10nKey::SettingsUpdateWindowsAllUsers).to_string()
        }
        UpdateInstallHint::MissingPackage(name) => {
            t_fmt(L10nKey::SettingsUpdateMissingPackage, &[("name", name)])
        }
        UpdateInstallHint::MissingChecksums => {
            t(L10nKey::SettingsUpdateMissingChecksums).to_string()
        }
    }
}

fn human_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    format!("{:.1} MB", bytes as f64 / MB)
}

/// The shape of a persisted [`PendingUpdate`]. A plan written by a build
/// whose updater invocation differs from this one's is discarded rather than
/// launched: its staged helper is the *old* build's updater and would not
/// understand this build's arguments. Absent from pre-parameterization
/// plans, which deserialize as 0 and never match.
const PLAN_VERSION: u32 = 2;

/// A downloaded, verified package waiting to be installed.
///
/// Splitting "fetch" from "install" is the point of the whole design: it turns
/// the question put to the user from "will you spend five minutes on this now"
/// into "may I restart", which is the difference between an update that gets
/// applied and one that gets postponed indefinitely.
///
/// The parent pid is *not* stored. It is the one argument that cannot survive a
/// restart, so `launch` supplies it fresh — see `PreparedUpdate::args`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PendingUpdate {
    pub version: String,
    /// Whether the next launch installs this without asking. False for a
    /// package that was merely fetched ahead of time: it waits in Settings.
    #[serde(default)]
    pub apply_on_launch: bool,
    /// See [`PLAN_VERSION`].
    #[serde(default)]
    plan_version: u32,
    updater: PathBuf,
    command: String,
    rest: Vec<PathBuf>,
    config_dir: Option<PathBuf>,
    stage: PathBuf,
    /// Windows, all-users Inno layout: install through the elevated chain
    /// (#504) rather than by spawning the staged helper directly.
    #[serde(default)]
    needs_elevation: bool,
    /// The staged package's digest as the release server published it. The
    /// elevated chain's trust anchor: the checksums file beside the package
    /// cannot serve there, because a medium-integrity process can rewrite
    /// both together.
    #[serde(default)]
    expected_sha256: Option<String>,
}

impl PendingUpdate {
    /// Whether the package is still on disk and still speaks this build's
    /// updater protocol. Staging lives in a temporary directory that a
    /// cleaner, an antivirus, or a reboot may have taken; the plan version
    /// is the other half — see [`PLAN_VERSION`].
    pub fn is_usable(&self) -> bool {
        self.plan_version == PLAN_VERSION && self.updater.is_file() && self.stage.is_dir()
    }

    fn launch(&self) -> Result<()> {
        PreparedUpdate {
            updater: self.updater.clone(),
            command: self.command.clone(),
            rest: self.rest.clone(),
            config_dir: self.config_dir.clone(),
            stage: self.stage.clone(),
            needs_elevation: self.needs_elevation,
            expected_sha256: self.expected_sha256.clone(),
        }
        .launch()
    }

    /// The staged plan read back through the shared contract: the seven
    /// persisted positionals parse into the same `InstallPlan` shape the
    /// updater executable installs from (see
    /// `lyrel_updater::windows::InstallPlan::parse_rest`). A plan that
    /// cannot name every piece is not elevated.
    #[cfg(target_os = "windows")]
    fn elevated_plan(&self) -> Option<lyrel_updater::windows::InstallPlan> {
        if !self.needs_elevation
            || self.command != lyrel_updater::windows::InstallPlan::COMMAND
            || self.rest.len() != 7
            || self.expected_sha256.is_none()
        {
            return None;
        }
        lyrel_updater::windows::InstallPlan::parse_rest(&self.rest, std::process::id()).ok()
    }
}

/// How asking Windows to start the privileged half ended. Only `Started`
/// hands the machine to elevated processes; `Declined` means the user
/// answered the UAC prompt with "no" and nothing ever ran elevated.
#[cfg(target_os = "windows")]
enum ElevationStart {
    Started,
    Declined,
}

#[cfg(target_os = "windows")]
impl PendingUpdate {
    /// Spawns the de-elevated relaunch watcher, then raises the single UAC
    /// prompt that covers both privileged stages (#504).
    ///
    /// The watcher goes first so a declined prompt leaves exactly one
    /// medium-integrity process to reap. The elevated half is always the
    /// *installed* updater — the trust root a medium-integrity process cannot
    /// rewrite — and everything it needs arrives as arguments, because an
    /// elevated child (over-the-shoulder especially) does not inherit this
    /// process's environment.
    fn launch_elevated(&self) -> Result<ElevationStart> {
        use windows_sys::Win32::Foundation::ERROR_CANCELLED;

        let plan = self
            .elevated_plan()
            .context("the staged package does not describe an elevated install")?;
        // The prompt names the installation this process is running from, not
        // the one the plan names. `update.json` lives in the user's config
        // directory: a plan naming some other directory would aim a UAC
        // prompt — and the elevated half's `<install-dir>` — at a binary of
        // the plan writer's choosing.
        let installed_updater =
            bundled_updater().context("lyrel-updater.exe is not installed beside this app")?;
        let installed_dir = installed_updater
            .parent()
            .context("the installed updater names no directory")?
            .to_path_buf();
        let Some(status) = update_elevation_status_path() else {
            anyhow::bail!("no config directory for the elevation status file");
        };
        // The watcher requires it: without the outcome file the install's
        // result would die with the elevated chain (#540).
        let Some(outcome) = update_outcome_path() else {
            anyhow::bail!("no config directory for the install outcome file");
        };
        // The digest anchors the whole chain; a plan without one is not an
        // elevated plan at all.
        let expected_sha256 = self
            .expected_sha256
            .clone()
            .context("the staged package does not describe an elevated install")?;
        let app = std::env::current_exe().context("locating the running app")?;
        // Stale markers from an earlier attempt have to be gone: the watcher
        // reads both files, and would otherwise act on a dead attempt's
        // answer.
        let _ = std::fs::remove_file(&status);
        let _ = std::fs::remove_file(&outcome);

        // The watcher goes first so a declined prompt leaves exactly one
        // medium-integrity process to reap; its argv is the WatcherPlan
        // contract from lyrel_updater.
        let watcher_plan = lyrel_updater::windows::WatcherPlan {
            status_file: status.clone(),
            result_file: outcome.clone(),
            app,
            log: plan.log.clone(),
            version: plan.expected_version.clone(),
            // So the watcher can tell a GUI that is quitting from one that
            // stayed: a declined prompt leaves this process on screen, and
            // the relaunch it would otherwise perform on its own timeout
            // would put a second window beside it.
            gui_pid: Some(std::process::id()),
            // The watcher's whole reason to exist is the relaunch; the
            // relaunched app must answer for the same config directory
            // this process staged the update against (#504).
            config_dir: self.config_dir.clone(),
        };
        let mut watcher = Command::new(&self.updater);
        watcher.args(watcher_plan.argv());
        let mut watcher = lyrel_core::core::proc::hide_console(&mut watcher)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("launching the relaunch watcher")?;

        // Everything the privileged first stage needs crosses on its command
        // line, quoted for the CRT splitter (see
        // `lyrel_updater::windows::ElevatedStagePlan::command_line`).
        let stage_plan = lyrel_updater::windows::ElevatedStagePlan {
            gui_pid: std::process::id(),
            installer: plan.installer,
            asset_name: plan.asset_name,
            install_dir: installed_dir.clone(),
            expected_version: plan.expected_version,
            log: plan.log,
            stage: plan.stage,
            expected_sha256,
            status_file: status,
            result_file: Some(outcome),
            config_dir: self.config_dir.clone(),
        };
        let parameters = stage_plan.command_line();
        match shell_execute_elevated(&installed_updater, &parameters, &installed_dir) {
            Ok(()) => Ok(ElevationStart::Started),
            Err(code) => {
                // Whatever the answer was, the watcher must not outlive this
                // process when no elevated half is coming: it would spend its
                // whole 15-minute grace waiting for a chain that will never
                // report, while the app it was to relaunch is still running.
                let _ = watcher.kill();
                let _ = std::fs::remove_file(&stage_plan.status_file);
                if code == ERROR_CANCELLED {
                    return Ok(ElevationStart::Declined);
                }
                Err(anyhow::anyhow!(
                    "asking Windows to run the install elevated failed (error {code})"
                ))
            }
        }
    }
}

/// Starts `executable` elevated — the `runas` verb is what turns the request
/// into exactly one UAC prompt — and returns as soon as Windows answers. The
/// elevated process is deliberately not tracked by handle: the status file
/// and the watcher own liveness from here, which is what lets this process
/// quit immediately.
///
/// The error case carries the raw Windows error code so the caller can tell
/// "the user said no" (`ERROR_CANCELLED`) apart from a genuine launch
/// failure.
#[cfg(target_os = "windows")]
fn shell_execute_elevated(
    executable: &Path,
    parameters: &std::ffi::OsStr,
    working_dir: &Path,
) -> std::result::Result<(), u32> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW, ShellExecuteExW};
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE;

    fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
        value.encode_wide().chain(std::iter::once(0)).collect()
    }

    let verb = wide(std::ffi::OsStr::new("runas"));
    let file = wide(executable.as_os_str());
    let params = wide(parameters);
    let directory = wide(working_dir.as_os_str());
    // SAFETY: zero-initializing is valid for this all-POD struct; every field
    // that matters is set below.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    // No error dialog from the shell itself: a decline is a normal answer the
    // caller handles, and a real failure is reported in-process.
    info.fMask = SEE_MASK_FLAG_NO_UI;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.lpDirectory = directory.as_ptr();
    // The updater is a console program; an elevated console window flashing
    // up beside the GUI reads as a crash.
    info.nShow = SW_HIDE;
    // SAFETY: `info` is fully initialized, and every pointer names a
    // NUL-terminated buffer that outlives the call.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: called immediately after the failed call on the same
        // thread, so the error code is the one ShellExecuteExW set.
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FailureRecord {
    pub version: String,
    pub detail: String,
    /// The installer reported failure after the target version reached disk.
    #[serde(default)]
    installed: bool,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct UpdateState {
    /// The version a dialog has already been shown for. Paired with
    /// `remind_after`, which decides when that stops counting.
    #[serde(default)]
    last_prompted: Option<String>,
    /// Unix seconds after which `last_prompted` may prompt again.
    #[serde(default)]
    remind_after: Option<u64>,
    #[serde(default)]
    last_failure: Option<FailureRecord>,
    #[serde(default)]
    pending: Option<PendingUpdate>,
}

impl UpdateState {
    fn path() -> Option<std::path::PathBuf> {
        lyrel_core::core::config::config_path("update.json")
    }

    fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            log::warn!("failed to parse {}: {e}; ignoring", path.display());
            Self::default()
        })
    }

    fn save(&self) -> bool {
        let Some(path) = Self::path() else {
            return false;
        };
        let json = match serde_json::to_string_pretty(self) {
            Ok(j) => j,
            Err(e) => {
                log::warn!("failed to serialize update state: {e}");
                return false;
            }
        };
        if let Err(e) = lyrel_core::core::config::write_atomic(&path, json.as_bytes()) {
            log::warn!("failed to write {}: {e}", path.display());
            return false;
        }
        true
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
struct LatestRelease {
    tag_name: String,
    assets: Vec<GitHubAsset>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

impl LatestRelease {
    fn stable_version(&self) -> Option<semver::Version> {
        if self.draft || self.prerelease {
            return None;
        }
        let version = parse_version(&self.tag_name)?;
        (version.pre.is_empty()
            && self.assets.iter().any(|asset| {
                desktop_asset_version(&asset.name)
                    .and_then(parse_version)
                    .as_ref()
                    == Some(&version)
            }))
        .then_some(version)
    }
}

#[derive(Clone, Debug, serde::Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
}

#[derive(serde::Deserialize)]
struct GitHubError {
    message: String,
}

// Exact desktop suffixes shared by release qualification and package offers.
// macOS desktop packages exist for Apple Silicon only, Windows for x64 only.
const MACOS_ARM64_ZIP_SUFFIX: &str = "-macos-arm64.zip";
const MACOS_ARM64_DMG_SUFFIX: &str = "-macos-arm64.dmg";
const WINDOWS_X86_64_ZIP_SUFFIX: &str = "-windows-x86_64.zip";
const WINDOWS_X86_64_SETUP_SUFFIX: &str = "-windows-x86_64-setup.exe";

/// Only actual supported desktop package shapes qualify a release as desktop.
/// Server binaries, mobile packages and similarly named attachments do not.
fn desktop_asset_version(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("lyrel-")?;
    [
        MACOS_ARM64_ZIP_SUFFIX,
        MACOS_ARM64_DMG_SUFFIX,
        WINDOWS_X86_64_ZIP_SUFFIX,
        WINDOWS_X86_64_SETUP_SUFFIX,
    ]
    .iter()
    .find_map(|suffix| rest.strip_suffix(*suffix))
}

/// Give gpui an HTTP client, so an `img` with a web URL can load.
///
/// Until this runs gpui holds a null client and every remote image quietly
/// fails. The only remote images lyrel draws are the GitHub-hosted ones in an
/// issue's text (see `lyrel_insights::github::markdown`). Built with the update check's
/// user agent and proxy; a proxy changed later applies from the next launch.
pub(crate) fn install_image_client(cx: &mut App) {
    let manual_proxy = cx.global::<Config>().http_proxy.clone();
    match build_http_client(manual_proxy.as_deref()) {
        Ok(client) => cx.set_http_client(std::sync::Arc::new(client)),
        Err(err) => log::warn!("no HTTP client for images: {err:#}"),
    }
}

fn build_http_client(manual_proxy: Option<&str>) -> Result<ReqwestClient> {
    let user_agent = concat!("lyrel/", env!("CARGO_PKG_VERSION"));
    // Normalise through the same helper the downloader uses, so a bare
    // `127.0.0.1:7890` proxies the check as well as the download.
    if let Some(proxy) = manual_proxy
        .and_then(lyrel_core::daemon::install::proxy::normalize_manual)
        .and_then(|url| http_client::Url::parse(&url).ok())
    {
        ReqwestClient::proxy_and_user_agent(Some(proxy), user_agent).context("building HTTP client")
    } else {
        ReqwestClient::user_agent(user_agent).context("building HTTP client")
    }
}

async fn fetch_json<T: serde::de::DeserializeOwned>(
    client: &ReqwestClient,
    url: &str,
) -> Result<T> {
    let request = http_client::Request::get(url)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .follow_redirects(RedirectPolicy::FollowAll)
        .body(AsyncBody::default())
        .context("building request")?;

    let mut response = client.send(request).await.context("sending the request")?;

    if !response.status().is_success() {
        let status = response.status().as_u16();
        let rate_remaining = response
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let rate_reset = response
            .headers()
            .get("x-ratelimit-reset")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let mut body = Vec::new();
        let _ = response
            .body_mut()
            .take(8 * 1024)
            .read_to_end(&mut body)
            .await;
        anyhow::bail!(github_http_error(
            status,
            rate_remaining.as_deref(),
            rate_reset.as_deref(),
            &body,
            now_secs(),
        ));
    }

    let mut body = Vec::new();
    response
        .body_mut()
        .read_to_end(&mut body)
        .await
        .context("reading response body")?;

    serde_json::from_slice(&body).context("parsing JSON")
}

fn github_http_error(
    status: u16,
    rate_remaining: Option<&str>,
    rate_reset: Option<&str>,
    body: &[u8],
    now: u64,
) -> String {
    let message = serde_json::from_slice::<GitHubError>(body)
        .ok()
        .map(|error| sanitize_github_message(&error.message));
    // 403 is what the REST API has always answered a spent quota with; 429 is
    // what it increasingly answers instead, and both carry the same headers.
    let rate_limited = matches!(status, 403 | 429)
        && (rate_remaining == Some("0")
            || message.as_deref().is_some_and(|message| {
                message.to_ascii_lowercase().contains("rate limit exceeded")
            }));

    if rate_limited {
        let retry = rate_reset
            .and_then(|reset| reset.parse::<u64>().ok())
            .filter(|reset| *reset > now)
            .map(|reset| {
                let minutes = (reset - now).div_ceil(60);
                let suffix = if minutes == 1 { "" } else { "s" };
                format!("try again in about {minutes} minute{suffix}")
            })
            .unwrap_or_else(|| "try again shortly".to_string());
        return format!("GitHub API rate limit exceeded; {retry} (HTTP {status})");
    }

    match message.filter(|message| !message.is_empty()) {
        Some(message) => format!("GitHub returned HTTP {status}: {message}"),
        None => format!("GitHub returned HTTP {status}"),
    }
}

fn sanitize_github_message(message: &str) -> String {
    let single_line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let shortened: String = chars.by_ref().take(200).collect();
    if chars.next().is_some() {
        format!("{shortened}…")
    } else {
        shortened
    }
}

/// GitHub's publication order and manually selected "latest" need not follow
/// SemVer precedence. Walk the stable feed before choosing an update.
async fn fetch_latest_release(manual_proxy: Option<String>) -> Result<(LatestRelease, String)> {
    let client = build_http_client(manual_proxy.as_deref())?;
    let release = find_stable_desktop_release(async |page| {
        fetch_json(
            &client,
            &format!("https://api.github.com/repos/{REPO}/releases?per_page=100&page={page}"),
        )
        .await
        .context("requesting desktop releases")
    })
    .await?;
    let version = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name)
        .to_string();
    Ok((release, version))
}

async fn find_stable_desktop_release(
    mut fetch_page: impl AsyncFnMut(usize) -> Result<Vec<LatestRelease>>,
) -> Result<LatestRelease> {
    let mut page = 1;
    let mut newest: Option<(semver::Version, LatestRelease)> = None;
    loop {
        let releases = fetch_page(page).await?;
        let last_page = releases.len() < 100;
        for release in releases {
            let Some(version) = release.stable_version() else {
                continue;
            };
            if newest
                .as_ref()
                .is_none_or(|(current, _)| version.cmp_precedence(current).is_gt())
            {
                newest = Some((version, release));
            }
        }
        if last_page {
            return newest
                .map(|(_, release)| release)
                .context("no stable desktop release is available");
        }
        page += 1;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReleaseAsset {
    name: String,
    url: String,
    checksums_url: String,
}

struct AssetSelection {
    asset: Option<ReleaseAsset>,
    reason: Option<UpdateInstallHint>,
    #[cfg(target_os = "windows")]
    needs_elevation: bool,
}

fn select_release_asset(version: &str, assets: &[GitHubAsset]) -> AssetSelection {
    select_release_asset_for(package_for_current_install(version), assets)
}

fn select_release_asset_for(
    package: Result<PackageOffer, UpdateInstallHint>,
    assets: &[GitHubAsset],
) -> AssetSelection {
    let offer = match package {
        Ok(offer) => offer,
        Err(reason) => {
            return AssetSelection {
                asset: None,
                reason: Some(reason),
                #[cfg(target_os = "windows")]
                needs_elevation: false,
            };
        }
    };
    let name = offer.name;
    let Some(asset) = assets.iter().find(|asset| asset.name == name) else {
        return AssetSelection {
            asset: None,
            reason: Some(UpdateInstallHint::MissingPackage(name)),
            #[cfg(target_os = "windows")]
            needs_elevation: false,
        };
    };
    let Some(checksums) = assets.iter().find(|asset| asset.name == "checksums.txt") else {
        return AssetSelection {
            asset: None,
            reason: Some(UpdateInstallHint::MissingChecksums),
            #[cfg(target_os = "windows")]
            needs_elevation: false,
        };
    };
    AssetSelection {
        asset: Some(ReleaseAsset {
            name,
            url: asset.browser_download_url.clone(),
            checksums_url: checksums.browser_download_url.clone(),
        }),
        reason: None,
        #[cfg(target_os = "windows")]
        needs_elevation: offer.needs_elevation,
    }
}

/// The release package this installation can replace itself with. Split from
/// the bare filename so the Windows Inno layout can carry "yes, but the
/// install needs a UAC prompt" alongside it (#504).
#[derive(Debug)]
struct PackageOffer {
    name: String,
    #[cfg(target_os = "windows")]
    needs_elevation: bool,
}

impl PackageOffer {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn plain(name: String) -> Self {
        Self {
            name,
            #[cfg(target_os = "windows")]
            needs_elevation: false,
        }
    }
}

/// The release package this installation can replace itself with, or the
/// reason it cannot.
fn package_for_current_install(version: &str) -> Result<PackageOffer, UpdateInstallHint> {
    #[cfg(target_os = "macos")]
    {
        let Some(app) = current_macos_app_bundle() else {
            return Err(UpdateInstallHint::UnsupportedMacos);
        };
        if !is_macos_update_writable(&app) || bundled_updater().is_none() {
            return Err(UpdateInstallHint::UnsupportedMacos);
        }
        // macOS desktop builds are Apple Silicon only; an Intel process has no
        // package to replace itself with.
        if !cfg!(target_arch = "aarch64") {
            return Err(UpdateInstallHint::UnsupportedMacos);
        }
        let suffix = MACOS_ARM64_ZIP_SUFFIX;
        return Ok(PackageOffer::plain(format!("lyrel-{version}{suffix}")));
    }
    #[cfg(target_os = "windows")]
    {
        let Some(layout) = current_windows_update_layout() else {
            return Err(UpdateInstallHint::UnsupportedWindows);
        };
        let needs_elevation = match windows_layout_updatability(&layout) {
            WindowsUpdatability::Updatable => false,
            WindowsUpdatability::NeedsElevation => true,
            WindowsUpdatability::Unsupported(hint) => return Err(hint),
        };
        if !layout.directory().join("lyrel-updater.exe").is_file() {
            return Err(UpdateInstallHint::UnsupportedWindows);
        }
        // UAC is pointed at the *installed* updater, so the elevated chain is
        // only as real as the verbs that binary speaks: one from a release
        // before the verbs existed keeps today's answer — the release page.
        if needs_elevation && !updater_speaks_elevation(layout.directory()) {
            return Err(UpdateInstallHint::WindowsAllUsersInstall);
        }
        windows_package_for_layout(version, &layout)
            .map(|name| PackageOffer {
                name,
                needs_elevation,
            })
            .ok_or(UpdateInstallHint::UnsupportedWindows)
    }
}

/// Whether the updater installed beside this app speaks the elevation verbs
/// (`elevated-stage` / `install-elevated` / `relaunch-watcher`). Probed by
/// execution rather than version comparison: the capability list is the
/// contract, and a manually downgraded or side-loaded binary answers for
/// itself. One short-lived process per check; an updater that predates the
/// verb exits with its usage error, which is the same "no".
#[cfg(target_os = "windows")]
fn updater_speaks_elevation(install_dir: &Path) -> bool {
    let updater = install_dir.join("lyrel-updater.exe");
    let mut command = Command::new(&updater);
    command
        .arg("capabilities")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let output = lyrel_core::core::proc::hide_console(&mut command).output();
    let Ok(output) = output else { return false };
    output.status.success() && lyrel_updater::capabilities_cover_elevation(&output.stdout)
}

fn prepare_update(
    version: &str,
    asset: &ReleaseAsset,
    generation: u64,
    progress: &DownloadProgress,
) -> Result<PreparedUpdate> {
    // Runs off the main thread, so the `Config` global is out of reach.
    let cfg = Config::load();
    let fetcher =
        lyrel_core::daemon::install::download::HttpsFetcher::new(cfg.http_proxy.as_deref());
    // Fetched without progress: a few hundred bytes next to a 30 MB package.
    let checksums = fetcher
        .get(&asset.checksums_url)
        .map_err(anyhow::Error::msg)
        .context("downloading checksums.txt")?;
    let archive = fetcher
        .get_cancellable(&asset.url, &|received, total| {
            if !download_is_current(generation) {
                return ControlFlow::Break(());
            }
            progress.received.store(received, Ordering::Relaxed);
            progress.total.store(total.unwrap_or(0), Ordering::Relaxed);
            ControlFlow::Continue(())
        })
        .map_err(anyhow::Error::msg)
        .with_context(|| format!("downloading {}", asset.name))?;
    anyhow::ensure!(download_is_current(generation), "update download cancelled");
    progress.verifying.store(true, Ordering::Relaxed);
    #[cfg(target_os = "macos")]
    {
        return prepare_macos_update(version, &asset.name, &archive, &checksums);
    }
    #[cfg(target_os = "windows")]
    {
        prepare_windows_update(version, &asset.name, &archive, &checksums)
    }
}

#[derive(Debug)]
struct PreparedUpdate {
    updater: PathBuf,
    /// The updater subcommand: `install`, or `install-portable` on Windows.
    command: String,
    /// Every argument after the parent pid.
    rest: Vec<PathBuf>,
    config_dir: Option<PathBuf>,
    stage: PathBuf,
    /// Windows, all-users Inno layout: launch through the elevated chain
    /// (#504), not by spawning the staged helper directly.
    needs_elevation: bool,
    /// See [`PendingUpdate::expected_sha256`].
    expected_sha256: Option<String>,
}

impl PreparedUpdate {
    /// The pid is filled in here rather than baked into `rest`, so a plan
    /// written to disk today still names the right process when a launch
    /// tomorrow runs it.
    fn args(&self) -> Vec<PathBuf> {
        let mut args = Vec::with_capacity(self.rest.len() + 2);
        args.push(PathBuf::from(&self.command));
        args.push(std::process::id().to_string().into());
        args.extend(self.rest.iter().cloned());
        args
    }

    fn into_pending(self, version: String, apply_on_launch: bool) -> PendingUpdate {
        PendingUpdate {
            version,
            apply_on_launch,
            plan_version: PLAN_VERSION,
            updater: self.updater,
            command: self.command,
            rest: self.rest,
            config_dir: self.config_dir,
            stage: self.stage,
            needs_elevation: self.needs_elevation,
            expected_sha256: self.expected_sha256,
        }
    }

    fn launch(&self) -> Result<()> {
        let mut command = Command::new(&self.updater);
        command.args(self.args());
        let outcome = update_outcome_path();
        for arg in updater_tail_args(self.config_dir.as_deref(), outcome.as_deref()) {
            command.arg(arg);
        }
        if let Some(outcome) = &outcome {
            // A result from an earlier attempt has to be gone before this one
            // starts: a helper that dies before writing its own would
            // otherwise be read as having written *that* one.
            let _ = std::fs::remove_file(outcome);
        }
        lyrel_core::core::proc::hide_console(&mut command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .inspect_err(|_| {
                let _ = std::fs::remove_dir_all(&self.stage);
            })
            .context("launching lyrel-updater")?;
        Ok(())
    }
}

/// Where the updater records how the install ended; the next launch merges it
/// into the update state (`absorb_update_outcome_at_launch`).
fn update_outcome_path() -> Option<PathBuf> {
    lyrel_core::core::config::config_path(lyrel_updater::outcome::OUTCOME_FILE_NAME)
}

/// The file the privileged first stage writes its pid into so the de-elevated
/// watcher can tell the chain apart from a UAC prompt nobody has answered
/// yet. It cannot live in the privileged staging directory (the watcher's
/// token may not read there), so it sits next to the outcome file: an
/// administrator can write the user's config directory under every elevation
/// shape, including over-the-shoulder (#504).
#[cfg(target_os = "windows")]
fn update_elevation_status_path() -> Option<PathBuf> {
    lyrel_core::core::config::config_path("update-elevation.status")
}

/// The named options after the positional arguments. Everything the updater
/// must know about this process's configuration crosses as arguments, never
/// the environment: on Windows an elevated (UAC) child does not inherit the
/// spawning process's environment, so a `LYREL_CONFIG_DIR` set there would
/// fall back to the administrator's config directory exactly in the case
/// that needs the caller's (#504). The updater re-exports the variable for
/// the children it spawns itself. The flag layout lives in
/// `lyrel_updater::TailOptions`, the parser the updater executable shares.
fn updater_tail_args(config_dir: Option<&Path>, outcome: Option<&Path>) -> Vec<std::ffi::OsString> {
    lyrel_updater::TailOptions {
        config_dir: config_dir.map(Path::to_path_buf),
        result_file: outcome.map(Path::to_path_buf),
    }
    .argv()
}

#[cfg(target_os = "macos")]
fn update_staging_dir(parent: &Path) -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix(".lyrel-update-")
        .tempdir_in(parent)
        .context("creating update staging directory")
}

#[cfg(target_os = "windows")]
fn system_update_staging_dir() -> Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("lyrel-update-")
        .tempdir()
        .context("creating the Windows update staging directory")
}

fn write_staged_asset(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    let path = dir.join(name);
    std::fs::write(&path, bytes).with_context(|| format!("writing {}", path.display()))?;
    Ok(path)
}

#[cfg(target_os = "macos")]
fn prepare_macos_update(
    version: &str,
    asset_name: &str,
    archive: &[u8],
    checksums: &[u8],
) -> Result<PreparedUpdate> {
    let current =
        current_macos_app_bundle().context("lyrel is not running from an application bundle")?;
    let parent = current
        .parent()
        .context("lyrel.app has no parent directory")?;
    let updater = bundled_updater().context("lyrel-updater is not bundled with this app")?;
    let staging = update_staging_dir(parent)?;
    let dir = staging.path().to_path_buf();
    let archive = write_staged_asset(&dir, asset_name, archive)?;
    let checksums = write_staged_asset(&dir, "checksums.txt", checksums)?;
    let log = log_path(&dir)?;
    // One plan shape drives the pre-flight verification and the persisted
    // install plan; the argv layouts live in lyrel_updater (see
    // `lyrel_updater::macos`).
    let plan = lyrel_updater::macos::InstallPlan {
        parent_pid: 0, // supplied fresh by the launch that runs the plan
        current: current.clone(),
        archive: archive.clone(),
        checksums: checksums.clone(),
        asset_name: asset_name.to_string(),
        stage: dir.clone(),
        expected_version: version.to_string(),
        log,
        config_dir: lyrel_core::core::config::config_dir_path(),
        result_file: None,
    };
    run_updater(&updater, plan.verify_plan().argv())?;
    let dir = staging.keep();
    let rest = plan.rest();
    Ok(PreparedUpdate {
        updater,
        command: lyrel_updater::macos::InstallPlan::COMMAND.to_string(),
        rest,
        config_dir: plan.config_dir.clone(),
        stage: dir,
        needs_elevation: false,
        expected_sha256: None,
    })
}

#[cfg(target_os = "windows")]
fn prepare_windows_update(
    version: &str,
    asset_name: &str,
    package: &[u8],
    checksums: &[u8],
) -> Result<PreparedUpdate> {
    let layout = current_windows_update_layout()
        .context("lyrel is not running from a recognized Windows installation")?;
    // Re-checked here rather than trusting the check that produced the offer:
    // an installation can be relocated, or its privileges changed, between the
    // update check and the user pressing the button.
    let updatability = windows_layout_updatability(&layout);
    let needs_elevation = match updatability {
        WindowsUpdatability::Updatable => false,
        WindowsUpdatability::NeedsElevation => true,
        // This error surfaces in Settings as the update failure — the moment
        // the user most needs to understand it — so it is the localized hint,
        // not the English one meant for logs (#602).
        WindowsUpdatability::Unsupported(hint) => {
            anyhow::bail!("{}", localized_update_install_hint(&hint))
        }
    };
    let install_dir = layout.directory().to_path_buf();
    let bundled = bundled_updater().context("lyrel-updater.exe is not bundled with this app")?;

    // The digest the elevated chain trusts, taken from the downloaded
    // manifest rather than the staged copy of it: the staged file lands in a
    // user-writable directory, so it cannot anchor its own verification.
    // Computed for both Inno modes — a plan's elevation answer is re-derived
    // at launch, and the digest costs one manifest parse.
    let expected_sha256 = if matches!(layout, WindowsUpdateLayout::Inno(_)) {
        let manifest =
            std::str::from_utf8(checksums).context("checksums.txt is not valid UTF-8")?;
        Some(
            lyrel_core::daemon::install::checksums::expected_digest(manifest, asset_name)
                .map(|digest| lyrel_core::daemon::install::checksums::hex(&digest))
                .context("reading the staged package's digest from checksums.txt")?,
        )
    } else {
        None
    };

    let staging = system_update_staging_dir()?;
    let dir = staging.path().to_path_buf();
    let package = write_staged_asset(&dir, asset_name, package)?;
    let checksums = write_staged_asset(&dir, "checksums.txt", checksums)?;

    // Verification runs before the GUI commits to quitting. Both Windows
    // update modes repeat their archive checks after the parent exits. One
    // plan per layout drives the pre-flight argv and the persisted install
    // plan; the layouts live in lyrel_updater (see `lyrel_updater::windows`).
    let config_dir = lyrel_core::core::config::config_dir_path();
    let (command, rest) = match &layout {
        WindowsUpdateLayout::Inno(_) => {
            let verify = lyrel_updater::windows::VerifyPlan::Installer {
                installer: package.clone(),
                checksums: checksums.clone(),
                asset_name: asset_name.to_string(),
                expected_version: version.to_string(),
            };
            run_updater(&bundled, verify.argv())?;
            let plan = lyrel_updater::windows::InstallPlan {
                parent_pid: 0, // supplied fresh by the launch that runs it
                installer: package.clone(),
                checksums: checksums.clone(),
                asset_name: asset_name.to_string(),
                install_dir: install_dir.clone(),
                expected_version: version.to_string(),
                log: log_path(&dir)?,
                stage: dir.clone(),
                config_dir: config_dir.clone(),
                result_file: None,
                expected_sha256: None,
            };
            (lyrel_updater::windows::InstallPlan::COMMAND, plan.rest())
        }
        WindowsUpdateLayout::Portable(_) => {
            let verify = lyrel_updater::windows::VerifyPlan::Portable {
                archive: package.clone(),
                checksums: checksums.clone(),
                asset_name: asset_name.to_string(),
                expected_version: version.to_string(),
                stage: dir.clone(),
            };
            run_updater(&bundled, verify.argv())?;
            let plan = lyrel_updater::windows::PortableInstallPlan {
                parent_pid: 0, // supplied fresh by the launch that runs it
                archive: package.clone(),
                checksums: checksums.clone(),
                asset_name: asset_name.to_string(),
                install_dir: install_dir.clone(),
                expected_version: version.to_string(),
                log: log_path(&dir)?,
                stage: dir.clone(),
                config_dir: config_dir.clone(),
                result_file: None,
            };
            (
                lyrel_updater::windows::PortableInstallPlan::COMMAND,
                plan.rest(),
            )
        }
    };

    // Windows locks a running executable. Run a private copy from the staging
    // directory so Inno can replace the bundled helper in the installation.
    let updater = dir.join("lyrel-updater.exe");
    std::fs::copy(&bundled, &updater)
        .with_context(|| format!("copying the Windows updater to {}", updater.display()))?;

    let dir = staging.keep();
    Ok(PreparedUpdate {
        updater,
        command: command.to_string(),
        rest,
        config_dir,
        stage: dir,
        needs_elevation,
        expected_sha256,
    })
}

/// Where the updater's best-effort log lives; the config directory when one
/// is resolvable, else the staging directory.
#[cfg(any(target_os = "macos", target_os = "windows"))]
fn log_path(stage: &Path) -> Result<PathBuf> {
    let log = lyrel_core::core::config::config_path("update.log")
        .unwrap_or_else(|| stage.join("update.log"));
    if let Some(parent) = log.parent() {
        std::fs::create_dir_all(parent).context("creating the update log directory")?;
    }
    Ok(log)
}

#[cfg(target_os = "macos")]
fn current_macos_app_bundle() -> Option<PathBuf> {
    std::env::current_exe().ok()?.ancestors().find_map(|path| {
        (path.extension().and_then(|ext| ext.to_str()) == Some("app")).then(|| path.to_path_buf())
    })
}

#[cfg(target_os = "macos")]
fn is_macos_update_writable(app: &Path) -> bool {
    app.parent().is_some_and(can_stage_replacement_in)
}

#[cfg(target_os = "macos")]
fn bundled_updater() -> Option<PathBuf> {
    let updater = current_macos_app_bundle()?.join("Contents/MacOS/lyrel-updater");
    updater.is_file().then_some(updater)
}

#[cfg(target_os = "windows")]
fn bundled_updater() -> Option<PathBuf> {
    let updater = current_windows_update_layout()?
        .directory()
        .join("lyrel-updater.exe");
    updater.is_file().then_some(updater)
}

#[cfg(target_os = "windows")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum WindowsUpdateLayout {
    Inno(PathBuf),
    Portable(PathBuf),
}

#[cfg(target_os = "windows")]
impl WindowsUpdateLayout {
    fn directory(&self) -> &Path {
        match self {
            Self::Inno(directory) | Self::Portable(directory) => directory,
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_package_for_layout(version: &str, layout: &WindowsUpdateLayout) -> Option<String> {
    // Windows desktop packages exist for x64 only; a native ARM64 build has
    // no package to replace itself with.
    if !cfg!(target_arch = "x86_64") {
        return None;
    }
    let suffix = match layout {
        WindowsUpdateLayout::Inno(_) => WINDOWS_X86_64_SETUP_SUFFIX,
        WindowsUpdateLayout::Portable(_) => WINDOWS_X86_64_ZIP_SUFFIX,
    };
    Some(format!("lyrel-{version}{suffix}"))
}

#[cfg(target_os = "windows")]
fn current_windows_update_layout() -> Option<WindowsUpdateLayout> {
    let executable = std::env::current_exe().ok()?;
    windows_update_layout_for(&executable)
}

#[cfg(target_os = "windows")]
fn windows_update_layout_for(executable: &Path) -> Option<WindowsUpdateLayout> {
    let directory = executable.parent()?;
    let inno = directory.join(INNO_INSTALL_MARKER);
    let portable = directory.join(PORTABLE_MARKER);
    // A stale or mixed marker must not switch the installer shape.
    if inno.exists() {
        return (!portable.exists()
            && std::fs::read(inno).ok()?.as_slice() == INNO_INSTALL_MARKER_CONTENT)
            .then(|| WindowsUpdateLayout::Inno(directory.to_path_buf()));
    }
    (std::fs::read(portable).ok()? == PORTABLE_MARKER_CONTENT)
        .then(|| WindowsUpdateLayout::Portable(directory.to_path_buf()))
}

#[cfg(target_os = "windows")]
fn windows_directory_is_writable(directory: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".lyrel-update-write-test-")
        .tempfile_in(directory)
        .is_ok()
}

/// What this Windows installation layout means for an in-place update.
#[cfg(target_os = "windows")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum WindowsUpdatability {
    /// A per-user Inno install, or a writable portable directory: the
    /// updater runs as the signed-in user, no prompt involved.
    Updatable,
    /// An Inno install replacing it needs administrator rights for (#504):
    /// the elevated chain handles it — one announced UAC prompt, and the app
    /// never runs elevated itself.
    NeedsElevation,
    Unsupported(UpdateInstallHint),
}

/// Sorts the Windows installation layouts by what replacing them takes,
/// before anything is downloaded.
#[cfg(target_os = "windows")]
fn windows_layout_updatability(layout: &WindowsUpdateLayout) -> WindowsUpdatability {
    match layout {
        WindowsUpdateLayout::Inno(directory) => {
            if windows_inno_needs_elevation(directory) {
                return WindowsUpdatability::NeedsElevation;
            }
            WindowsUpdatability::Updatable
        }
        WindowsUpdateLayout::Portable(directory) => {
            if !windows_directory_is_writable(directory) {
                return WindowsUpdatability::Unsupported(UpdateInstallHint::UnsupportedWindows);
            }
            WindowsUpdatability::Updatable
        }
    }
}

#[cfg(target_os = "windows")]
fn windows_inno_needs_elevation(install_dir: &Path) -> bool {
    windows_inno_needs_elevation_for(
        windows_all_users_install_path().as_deref(),
        install_dir,
        windows_directory_is_writable(install_dir),
    )
}

/// Whether replacing this Inno installation would need administrator rights.
///
/// The updater runs the release Setup silently, as the signed-in user, from a
/// private staging directory. That is only correct for a per-user install.
/// Two independent signals, because either alone misreads a real machine:
///
///   * An all-users install records its state under `HKLM`. A silent Setup
///     launched without elevation resolves `{autopf}` to
///     `%LocalAppData%\Programs`, never sees that state, and installs a
///     *second* copy while the real installation goes untouched — or Inno
///     re-launches itself elevated and the user gets a bare UAC prompt for an
///     unsigned executable in `%TEMP%`, seconds after the GUI vanished.
///     Neither outcome is one lyrel should produce on its own initiative.
///   * A directory this process cannot write is one Setup cannot write
///     either, whatever the registry says. This also catches an installation
///     whose uninstall entry was pruned, relocated, or written by a different
///     user account.
///
/// Pure so the decision is unit-tested without touching the registry or
/// `C:\Program Files`.
#[cfg(target_os = "windows")]
fn windows_inno_needs_elevation_for(
    all_users_app_path: Option<&Path>,
    install_dir: &Path,
    writable: bool,
) -> bool {
    if all_users_app_path.is_some_and(|path| same_windows_directory(path, install_dir)) {
        return true;
    }
    !writable
}

/// Compares two Windows directory paths the way the filesystem does: without
/// regard to case, and without letting a trailing separator make
/// `C:\Program Files\lyrel\` a different place from `C:\Program Files\lyrel`.
/// Deliberately textual — `canonicalize` would hit the disk and answers
/// `\\?\`-prefixed, which is not what the registry stores.
#[cfg(target_os = "windows")]
fn same_windows_directory(left: &Path, right: &Path) -> bool {
    fn normalize(path: &Path) -> Option<String> {
        let text = path.to_str()?.trim_end_matches(['\\', '/']);
        (!text.is_empty()).then(|| text.to_lowercase())
    }
    match (normalize(left), normalize(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// The `{app}` directory of an all-users lyrel installation, read from the
/// machine hive. `AppId` is frozen in `windows-installer.iss` for exactly this
/// kind of lookup, and Inno stamps the resolved install directory into
/// `Inno Setup: App Path`. Absent for a per-user install, whose uninstall
/// entry lives under `HKCU` instead.
#[cfg(target_os = "windows")]
fn windows_all_users_install_path() -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
    };

    const UNINSTALL_KEY: &str = concat!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\",
        r"{E57DD2B4-E65D-4F13-9E2E-8D929125780A}_is1"
    );
    const APP_PATH_VALUE: &str = "Inno Setup: App Path";

    struct RegistryKey(HKEY);

    impl Drop for RegistryKey {
        fn drop(&mut self) {
            // SAFETY: only constructed from a successful `RegOpenKeyExW`, and
            // owns exactly one handle.
            unsafe {
                RegCloseKey(self.0);
            }
        }
    }

    fn wide(value: &str) -> Vec<u16> {
        std::ffi::OsStr::new(value)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let path = wide(UNINSTALL_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: `path` is NUL-terminated and live for the call; `key` is a valid
    // out-parameter, wrapped only when the call reports success. The lyrel
    // installer is x64-only, so the native 64-bit view is the only one its
    // uninstall entry can appear in.
    let code = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut key) };
    if code != ERROR_SUCCESS {
        return None;
    }
    let key = RegistryKey(key);

    let name = wide(APP_PATH_VALUE);
    let mut kind = 0u32;
    let mut bytes = 0u32;
    // SAFETY: the key is live, the value name is NUL-terminated, and the
    // type/size out-parameters are valid; a null data pointer asks for the
    // size only.
    let code = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut bytes,
        )
    };
    if code != ERROR_SUCCESS || kind != REG_SZ || bytes == 0 || !bytes.is_multiple_of(2) {
        return None;
    }

    let mut value = vec![0u16; bytes as usize / 2];
    // SAFETY: `value` is sized from the query above and stays live; Win32 is
    // told its capacity in bytes through `bytes`.
    let code = unsafe {
        RegQueryValueExW(
            key.0,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if code != ERROR_SUCCESS {
        return None;
    }
    value.truncate(bytes as usize / 2);
    while value.last() == Some(&0) {
        value.pop();
    }
    (!value.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&value)))
}

#[cfg(target_os = "macos")]
fn can_stage_replacement_in(dir: &Path) -> bool {
    tempfile::Builder::new()
        .prefix(".lyrel-update-write-test-")
        .tempfile_in(dir)
        .is_ok()
}

fn run_updater(updater: &Path, args: impl IntoIterator<Item = std::ffi::OsString>) -> Result<()> {
    let mut command = Command::new(updater);
    command.args(args);
    let output = lyrel_core::core::proc::hide_console(&mut command)
        .output()
        .context("running lyrel-updater verification")?;
    if !output.status.success() {
        anyhow::bail!(
            "lyrel-updater verification failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )
    }
    Ok(())
}

fn parse_version(version: &str) -> Option<semver::Version> {
    semver::Version::parse(version.strip_prefix('v').unwrap_or(version)).ok()
}

fn same_update_version(target: &str, current: &str) -> bool {
    parse_version(target)
        .zip(parse_version(current))
        .is_some_and(|(target, running)| target.cmp_precedence(&running).is_eq())
}

fn is_update_available(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(latest), Some(current)) => {
            latest.pre.is_empty() && latest.cmp_precedence(&current).is_gt()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_desktop_fallback_reads_past_a_page_of_mobile_releases() {
        let mut pages = Vec::new();
        let release = smol::block_on(find_stable_desktop_release(async |page| {
            pages.push(page);
            Ok(if page == 1 {
                vec![
                    LatestRelease {
                        tag_name: "mobile-v0.1.6".into(),
                        draft: false,
                        prerelease: false,
                        assets: vec![github_asset("lyrel-0.1.6-android-arm64.apk")],
                    };
                    100
                ]
            } else {
                vec![LatestRelease {
                    tag_name: "v26.9.4".into(),
                    draft: false,
                    prerelease: false,
                    assets: vec![github_asset("lyrel-26.9.4-macos-arm64.zip")],
                }]
            })
        }))
        .unwrap();
        assert_eq!(pages, [1, 2]);
        assert_eq!(release.tag_name, "v26.9.4");
    }

    #[test]
    fn an_intel_macos_package_does_not_qualify_as_a_desktop_release() {
        let release = LatestRelease {
            tag_name: "v27.1.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![github_asset("lyrel-27.1.0-macos-x86_64.zip")],
        };
        assert_eq!(release.stable_version(), None);
    }

    #[test]
    fn stable_feed_selects_highest_semver_across_pages_not_publication_order() {
        let release = |tag: &str, package: &str| LatestRelease {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![github_asset(package)],
        };
        let selected = smol::block_on(find_stable_desktop_release(async |page| {
            Ok(match page {
                1 => vec![release("v0.1.9", "lyrel-0.1.9-macos-arm64.zip"); 100],
                2 => vec![
                    release("v0.2.0", "lyrel-0.2.0-macos-arm64.zip"),
                    release("v0.1.10", "lyrel-0.1.10-windows-x86_64.zip"),
                ],
                _ => panic!("the short page ends pagination"),
            })
        }))
        .unwrap();
        assert_eq!(selected.tag_name, "v0.2.0");
    }

    #[test]
    fn stable_desktop_fallback_stops_at_the_end_and_propagates_errors() {
        let absent = smol::block_on(find_stable_desktop_release(async |_| Ok(vec![])));
        assert!(
            absent
                .unwrap_err()
                .to_string()
                .contains("no stable desktop release")
        );
        let failure = smol::block_on(find_stable_desktop_release(async |_| {
            anyhow::bail!("GitHub API rate limit exceeded")
        }));
        assert!(
            failure
                .unwrap_err()
                .to_string()
                .contains("rate limit exceeded")
        );
    }

    #[test]
    fn stable_desktop_filter_skips_mobile_drafts_and_prereleases() {
        let releases: Vec<LatestRelease> = serde_json::from_value(serde_json::json!([
            {"tag_name": "mobile-v0.1.6", "assets": [
                {"name": "lyrel-0.1.6-android-arm64.apk", "browser_download_url": "https://example.com/mobile"}
            ]},
            {"tag_name": "v26.9.6", "draft": true, "assets": [
                {"name": "lyrel-26.9.6-macos-arm64.zip", "browser_download_url": "https://example.com/draft"}
            ]},
            {"tag_name": "v26.9.5", "prerelease": true, "assets": [
                {"name": "lyrel-26.9.5-macos-arm64.zip", "browser_download_url": "https://example.com/prerelease"}
            ]},
            {"tag_name": "v26.9.5-rc.1", "assets": [
                {"name": "lyrel-26.9.5-rc.1-macos-arm64.zip", "browser_download_url": "https://example.com/unflagged-prerelease"}
            ]},
            {"tag_name": "v26.9.4", "draft": false, "prerelease": false, "assets": [
                {"name": "lyrel-26.9.4-macos-arm64.zip", "browser_download_url": "https://example.com/desktop"}
            ]}
        ])).unwrap();
        assert!(
            releases[..4]
                .iter()
                .all(|release| release.stable_version().is_none())
        );
        assert_eq!(
            releases
                .iter()
                .find(|release| release.stable_version().is_some())
                .unwrap()
                .tag_name,
            "v26.9.4"
        );
    }

    #[test]
    fn desktop_release_requires_a_matching_desktop_package() {
        let mut release = LatestRelease {
            tag_name: "v0.1.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![],
        };
        for name in [
            "SHA256SUMS",
            "lyrel-server-linux-x86_64-musl",
            "lyrel-0.1.0-android-arm64.apk",
            "lyrel-0.1.1-macos-arm64.zip",
            "lyrel-0.1.0-linux-x86_64.exe",
            "lyrel-0.1.0-linux-x86_64.tar.gz",
            "lyrel-0.1.0-linux-x86_64.AppImage",
            "lyrel-0.1.0-windows-mips.zip",
            "lyrel-0.1.0-macos-arm64.zip.sig",
        ] {
            release.assets.push(github_asset(name));
        }
        assert!(release.stable_version().is_none());
        release
            .assets
            .push(github_asset("lyrel-0.1.0-macos-arm64.zip"));
        assert!(release.stable_version().is_some());
    }

    #[test]
    fn github_rate_limit_error_says_when_to_retry() {
        let error = github_http_error(
            403,
            Some("0"),
            Some("4600"),
            br#"{"message":"API rate limit exceeded for 203.0.113.1."}"#,
            1000,
        );

        assert_eq!(
            error,
            "GitHub API rate limit exceeded; try again in about 60 minutes (HTTP 403)"
        );
    }

    /// GitHub answers a spent quota with 403 or 429 depending on the endpoint
    /// and the era. Only the 403 spelling used to reach the retry advice, so a
    /// 429 told the reader the quota was gone without saying when it returns.
    #[test]
    fn a_429_is_a_rate_limit_too() {
        let error = github_http_error(
            429,
            Some("0"),
            Some("1600"),
            br#"{"message":"API rate limit exceeded for 203.0.113.1."}"#,
            1000,
        );

        assert_eq!(
            error,
            "GitHub API rate limit exceeded; try again in about 10 minutes (HTTP 429)"
        );
    }

    #[test]
    fn expired_github_rate_limit_says_to_retry_shortly() {
        let error = github_http_error(
            403,
            Some("0"),
            Some("999"),
            br#"{"message":"API rate limit exceeded."}"#,
            1000,
        );

        assert_eq!(
            error,
            "GitHub API rate limit exceeded; try again shortly (HTTP 403)"
        );
    }

    #[test]
    fn github_json_error_keeps_a_short_actionable_message() {
        let error = github_http_error(
            404,
            None,
            None,
            br#"{"message":"Not Found\nPlease check the repository"}"#,
            1000,
        );

        assert_eq!(
            error,
            "GitHub returned HTTP 404: Not Found Please check the repository"
        );
    }

    fn github_asset(name: &str) -> GitHubAsset {
        GitHubAsset {
            name: name.to_string(),
            browser_download_url: format!("https://example.test/{name}"),
        }
    }

    #[test]
    fn release_asset_requires_the_platform_package_and_checksums() {
        let name = "lyrel-27.1.0-macos-arm64.zip";
        let assets = [github_asset(name), github_asset("checksums.txt")];
        let selected = select_release_asset_for(Ok(PackageOffer::plain(name.to_string())), &assets);
        assert_eq!(
            selected.asset,
            Some(ReleaseAsset {
                name: name.to_string(),
                url: format!("https://example.test/{name}"),
                checksums_url: "https://example.test/checksums.txt".to_string(),
            })
        );
        assert_eq!(selected.reason, None);
    }

    #[test]
    fn release_without_checksums_is_never_installable() {
        let name = "lyrel-27.1.0-macos-arm64.zip";
        let selected = select_release_asset_for(
            Ok(PackageOffer::plain(name.to_string())),
            &[github_asset(name)],
        );
        assert!(selected.asset.is_none());
        assert_eq!(selected.reason, Some(UpdateInstallHint::MissingChecksums));
    }

    #[test]
    fn release_without_the_exact_platform_package_is_never_guessed() {
        let selected = select_release_asset_for(
            Ok(PackageOffer::plain(
                "lyrel-27.1.0-macos-arm64.zip".to_string(),
            )),
            &[
                github_asset("lyrel-27.1.0-macos-x86_64.zip"),
                github_asset("checksums.txt"),
            ],
        );
        assert!(selected.asset.is_none());
        assert_eq!(
            selected.reason,
            Some(UpdateInstallHint::MissingPackage(
                "lyrel-27.1.0-macos-arm64.zip".to_string()
            ))
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn portable_backup_scan_separates_interrupted_from_finished() {
        let root = tempfile::tempdir().unwrap();
        let interrupted = root.path().join(".lyrel-update-backup-cut");
        std::fs::create_dir(&interrupted).unwrap();
        std::fs::write(interrupted.join(PORTABLE_BACKUP_INCOMPLETE), b"").unwrap();
        let finished = root.path().join(".lyrel-update-backup-done");
        std::fs::create_dir(&finished).unwrap();
        let legacy = root.path().join(".otherterm-update-backup-cut");
        std::fs::create_dir(&legacy).unwrap();
        std::fs::write(
            legacy.join(".otherterm-replace-incomplete"),
            b"legacy backup",
        )
        .unwrap();
        // Neither a user's directory nor a stray file may be touched.
        std::fs::create_dir(root.path().join("completions")).unwrap();
        std::fs::write(root.path().join(".lyrel-update-backup-not-a-dir"), b"file").unwrap();

        use std::os::windows::fs::OpenOptionsExt as _;
        let active = root.path().join(".lyrel-update-backup-active");
        std::fs::create_dir(&active).unwrap();
        let marker = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(active.join(PORTABLE_BACKUP_INCOMPLETE))
            .unwrap();

        let (got_interrupted, got_finished, got_active) = scan_portable_backups(root.path());
        assert!(got_active);
        drop(marker);
        let (after_exit, _, still_active) = scan_portable_backups(root.path());
        assert!(!still_active);
        assert!(after_exit.contains(&active));
        assert_eq!(got_interrupted, vec![interrupted]);
        assert_eq!(got_finished, vec![finished]);
        assert_eq!(
            std::fs::read(legacy.join(".otherterm-replace-incomplete")).unwrap(),
            b"legacy backup"
        );
    }

    #[test]
    fn stale_update_results_are_rejected_by_their_generation() {
        let status = UpdateStatus {
            check_generation: 8,
            download_generation: 13,
            ..UpdateStatus::default()
        };

        assert!(!status.accepts_check(7));
        assert!(status.accepts_check(8));
        assert!(!status.accepts_download(12));
        assert!(status.accepts_download(13));
    }

    #[test]
    fn invalid_semver_and_prereleases_never_become_stable_updates() {
        for latest in [
            "v1",
            "v1.2",
            "v01.2.3",
            "v1.2.3-",
            "v1.2.3+",
            "v1.2.3-rc.01",
            "v1.2.3+bad..meta",
            "v1.2.3-rc.1",
            "v1.2.3-beta",
            "vv1.2.3",
        ] {
            assert!(!is_update_available(latest, "0.1.0"), "{latest}");
        }
    }

    #[test]
    fn detects_newer_versions() {
        assert!(is_update_available("v0.1.1", "0.1.0"));
        assert!(is_update_available("v0.1.10", "0.1.9"));
        assert!(is_update_available("v0.2.0", "0.1.99"));
        assert!(is_update_available("v1.0.0", "0.9.99"));
    }

    #[test]
    fn ignores_same_or_older_versions() {
        assert!(!is_update_available("v0.1.0", "0.1.0"));
        assert!(!is_update_available("0.1.0", "v0.1.0"));
        assert!(!is_update_available("v0.1.0+rebuilt.2", "0.1.0+original.1"));
        assert!(!is_update_available("v0.1.9", "0.1.10"));
        assert!(!is_update_available("v0.1.0", "0.2.0"));
    }

    #[test]
    fn stable_releases_supersede_prereleases_without_downgrading() {
        assert!(is_update_available("v1.2.3", "1.2.3-rc.1"));
        assert!(!is_update_available("v1.2.2", "1.2.3-rc.1"));
        assert!(!is_update_available("v1.2.3-rc.1", "1.2.3"));
    }

    #[test]
    fn unsupported_desktop_and_server_only_releases_do_not_hide_a_supported_update() {
        let selected = smol::block_on(find_stable_desktop_release(async |_| {
            Ok(vec![
                LatestRelease {
                    tag_name: "v0.3.0".into(),
                    draft: false,
                    prerelease: false,
                    assets: vec![github_asset("lyrel-0.3.0-linux-x86_64.AppImage")],
                },
                LatestRelease {
                    tag_name: "v0.2.0".into(),
                    draft: false,
                    prerelease: false,
                    assets: vec![github_asset("lyrel-server-linux-x86_64-musl")],
                },
                LatestRelease {
                    tag_name: "v0.1.0".into(),
                    draft: false,
                    prerelease: false,
                    assets: vec![
                        github_asset("lyrel-server-linux-x86_64-musl"),
                        github_asset("lyrel-0.1.0-macos-arm64.zip"),
                    ],
                },
            ])
        }))
        .unwrap();
        assert_eq!(selected.tag_name, "v0.1.0");
    }

    #[test]
    fn unparseable_tag_never_prompts() {
        assert!(!is_update_available("garbage", "0.3.0"));
        assert!(!is_update_available("v0.3.1", "garbage"));
        assert!(!is_update_available("v0.4.0.1", "0.3.0"));
        assert!(!is_update_available("vv0.4.0", "0.3.0"));
    }

    #[test]
    fn update_state_round_trips_and_defaults() {
        let _lock = UPDATE_STATE_LOCK.lock().unwrap();
        lyrel_ui_base::config::pin_test_config_dir();
        let path = UpdateState::path().expect("config dir pinned");

        let _ = std::fs::remove_file(&path);
        assert_eq!(UpdateState::load().last_prompted, None);

        UpdateState {
            last_prompted: Some("0.4.0".into()),
            ..Default::default()
        }
        .save();
        assert_eq!(UpdateState::load().last_prompted.as_deref(), Some("0.4.0"));

        // A staged package has to survive the restart it exists for. Its
        // whole point is being applied by a *later* process than the one that
        // downloaded it.
        UpdateState {
            pending: Some(PendingUpdate {
                version: "27.0.0".into(),
                apply_on_launch: true,
                plan_version: PLAN_VERSION,
                updater: PathBuf::from("/tmp/lyrel-updater"),
                command: "install".into(),
                rest: vec![PathBuf::from("/tmp/stage/lyrel.zip")],
                config_dir: None,
                stage: PathBuf::from("/tmp/stage"),
                needs_elevation: false,
                expected_sha256: None,
            }),
            ..Default::default()
        }
        .save();
        let pending = UpdateState::load().pending.expect("pending round-trips");
        assert_eq!(pending.version, "27.0.0");
        assert!(pending.apply_on_launch);
        assert_eq!(pending.command, "install");

        let _ = std::fs::remove_file(&path);
    }

    /// The rule that replaced "prompted once, then silent forever".
    #[test]
    fn later_defers_a_version_instead_of_retiring_it() {
        let asked = UpdateState {
            last_prompted: Some("27.0.0".into()),
            ..Default::default()
        };
        // Already asked, no expiry set: stay quiet.
        assert!(!should_prompt(&asked, "27.0.0"));
        // A different version is a new question however recently we asked.
        assert!(should_prompt(&asked, "27.1.0"));

        let deferred = UpdateState {
            last_prompted: Some("27.0.0".into()),
            remind_after: Some(now_secs() + 3600),
            ..Default::default()
        };
        assert!(!should_prompt(&deferred, "27.0.0"));

        let due = UpdateState {
            last_prompted: Some("27.0.0".into()),
            remind_after: Some(now_secs().saturating_sub(1)),
            ..Default::default()
        };
        assert!(should_prompt(&due, "27.0.0"));
    }

    /// A failure must not leave the version marked as "already asked about",
    /// or one failed install retires it for good.
    #[test]
    fn a_failure_lets_the_version_prompt_again() {
        let mut state = UpdateState {
            last_prompted: Some("27.0.0".into()),
            remind_after: Some(now_secs() + 3600),
            ..Default::default()
        };
        assert!(!should_prompt(&state, "27.0.0"));

        // The bookkeeping half of `record_failure`, which needs an App to run.
        state.last_failure = Some(FailureRecord {
            version: "27.0.0".into(),
            detail: "downloading lyrel-27.0.0-macos-arm64.zip: timed out".into(),
            installed: false,
        });
        if state.last_prompted.as_deref() == Some("27.0.0") {
            state.last_prompted = None;
            state.remind_after = None;
        }
        assert!(should_prompt(&state, "27.0.0"));
    }

    /// Serializes the tests that touch the real `update.json` under the
    /// pinned per-process config dir (the pattern `update_guard`'s tests
    /// document: one shared state file, parallel tests, one lock).
    static UPDATE_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn updater_tail_args_carry_config_and_outcome_as_arguments() {
        assert_eq!(
            updater_tail_args(
                Some(Path::new(r"C:\cfg")),
                Some(Path::new(r"C:\cfg\update-outcome.json")),
            ),
            [
                std::ffi::OsString::from("--config-dir"),
                std::ffi::OsString::from(r"C:\cfg"),
                std::ffi::OsString::from("--result-file"),
                std::ffi::OsString::from(r"C:\cfg\update-outcome.json"),
            ]
        );
        // Each flag stands alone; a machine with no resolvable config dir
        // simply passes neither, which is the updater's pre-existing default.
        assert!(updater_tail_args(None, None).is_empty());
        assert_eq!(
            updater_tail_args(None, Some(Path::new("/tmp/outcome.json"))),
            [
                std::ffi::OsString::from("--result-file"),
                std::ffi::OsString::from("/tmp/outcome.json"),
            ]
        );
    }

    /// The whole outcome-file lifecycle in one test: the file and
    /// `update.json` are per-process global state, and parallel tests
    /// writing both would race each other.
    #[test]
    fn an_updater_outcome_is_absorbed_exactly_once() {
        use lyrel_updater::outcome::{UpdateOutcome, write_outcome};

        let _lock = UPDATE_STATE_LOCK.lock().unwrap();
        lyrel_ui_base::config::pin_test_config_dir();
        let state_path = UpdateState::path().expect("config dir pinned");
        let outcome_path = update_outcome_path().expect("config dir pinned");
        let _ = std::fs::remove_file(&state_path);
        let _ = std::fs::remove_file(&outcome_path);

        // No outcome: nothing changes, nothing is invented.
        absorb_update_outcome_at_launch();
        let state = UpdateState::load();
        assert!(state.last_failure.is_none() && state.last_prompted.is_none());

        // A failure lands in the state and — the #540 half — does not set the
        // version up to prompt again on its own right away: the throttle is
        // `remind_after`, never a retirement.
        write_outcome(
            &outcome_path,
            &UpdateOutcome {
                version: "27.0.0".into(),
                ok: false,
                detail: Some("the installer exited with code 5".into()),
            },
        )
        .unwrap();
        absorb_update_outcome_at_launch();
        let mut state = UpdateState::load();
        assert_eq!(
            state.last_failure,
            Some(FailureRecord {
                version: "27.0.0".into(),
                detail: "the installer exited with code 5".into(),
                installed: false,
            })
        );
        assert!(!should_prompt(&state, "27.0.0"));
        // The version is throttled, not retired: once the reminder expires the
        // question comes back — the same invariant
        // `a_failure_lets_the_version_prompt_again` pins for the in-process
        // path.
        let due = state
            .remind_after
            .expect("a failed install defers the next prompt rather than retiring it");
        assert!(due > now_secs());
        state.remind_after = Some(now_secs().saturating_sub(1));
        assert!(should_prompt(&state, "27.0.0"));
        assert!(!outcome_path.exists(), "the outcome is consumed once");

        // A later launch finds no file and changes nothing.
        absorb_update_outcome_at_launch();
        assert_eq!(
            UpdateState::load()
                .last_failure
                .as_ref()
                .map(|f| &f.version),
            Some(&"27.0.0".to_string())
        );

        // Manual install or a successful relaunch before the receipt exists.
        for version in [format!("v{}+other", current_version()), "0.0.0".into()] {
            UpdateState {
                last_prompted: Some(version.clone()),
                remind_after: Some(now_secs() + 3600),
                last_failure: Some(FailureRecord {
                    version,
                    detail: "first attempt failed".into(),
                    installed: false,
                }),
                ..Default::default()
            }
            .save();
            absorb_update_outcome_at_launch();
            let state = UpdateState::load();
            assert!(
                state.last_failure.is_none()
                    && state.last_prompted.is_none()
                    && state.remind_after.is_none()
            );
        }

        // A late failure for the installed version cannot replace a still-actionable failure.
        let future = FailureRecord {
            version: "27.0.0".into(),
            detail: "could not install a newer update".into(),
            installed: false,
        };
        UpdateState {
            last_failure: Some(future.clone()),
            ..Default::default()
        }
        .save();
        write_outcome(
            &outcome_path,
            &UpdateOutcome {
                version: current_version().into(),
                ok: false,
                detail: Some("late result".into()),
            },
        )
        .unwrap();
        absorb_update_outcome_at_launch();
        assert_eq!(UpdateState::load().last_failure.as_ref(), Some(&future));
        assert!(!outcome_path.exists());

        // A success naming some other version is stale (a hand-installed
        // rollback in between): dropped, never shown.
        write_outcome(
            &outcome_path,
            &UpdateOutcome {
                version: "99.0.0".into(),
                ok: true,
                detail: None,
            },
        )
        .unwrap();
        absorb_update_outcome_at_launch();
        assert_eq!(UpdateState::load().last_failure.as_ref(), Some(&future));

        // Corrupt receipts have no attributable target version.
        std::fs::write(&outcome_path, b"not json").unwrap();
        absorb_update_outcome_at_launch();
        assert_eq!(UpdateState::load().last_failure, Some(future));
        assert!(!outcome_path.exists());

        // Setup can exit unsuccessfully after placing the new executable.
        // The new GUI still shows that failure across launches until a
        // successful receipt for this build supersedes it.
        let detail = "the Windows installer exited with code 5";
        let _ = std::fs::remove_file(&state_path);
        write_outcome(
            &outcome_path,
            &UpdateOutcome {
                version: current_version().into(),
                ok: false,
                detail: Some(detail.into()),
            },
        )
        .unwrap();
        absorb_update_outcome_at_launch();
        assert!(!outcome_path.exists());
        absorb_update_outcome_at_launch();
        assert_eq!(UpdateState::load().last_failure.unwrap().detail, detail);
        write_outcome(
            &outcome_path,
            &UpdateOutcome {
                version: current_version().into(),
                ok: true,
                detail: None,
            },
        )
        .unwrap();
        absorb_update_outcome_at_launch();
        assert!(UpdateState::load().last_failure.is_none());

        let _ = std::fs::remove_file(&state_path);
    }

    #[test]
    fn a_staged_plan_supplies_a_fresh_parent_pid() {
        let prepared = PreparedUpdate {
            updater: PathBuf::from("/tmp/lyrel-updater"),
            command: "install".into(),
            rest: vec![PathBuf::from("/tmp/stage/lyrel.zip")],
            config_dir: None,
            stage: PathBuf::from("/tmp/stage"),
            needs_elevation: false,
            expected_sha256: None,
        };
        let args = prepared.args();
        assert_eq!(args[0], PathBuf::from("install"));
        // The pid is the one argument that cannot be persisted: a plan written
        // today names a process that is gone by the time it runs.
        assert_eq!(args[1], PathBuf::from(std::process::id().to_string()));
        assert_eq!(args[2], PathBuf::from("/tmp/stage/lyrel.zip"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_markers_distinguish_inno_portable_and_unknown_layouts() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("lyrel-app.exe");
        std::fs::write(&executable, b"test app").unwrap();
        assert_eq!(windows_update_layout_for(&executable), None);

        std::fs::write(root.path().join(".otherterm-inno-install"), b"inno-v1").unwrap();
        std::fs::write(root.path().join(".otherterm-portable"), b"portable-v1").unwrap();
        assert_eq!(windows_update_layout_for(&executable), None);

        std::fs::write(root.path().join(PORTABLE_MARKER), b"portable-v1").unwrap();
        assert_eq!(
            windows_update_layout_for(&executable),
            Some(WindowsUpdateLayout::Portable(root.path().to_path_buf()))
        );

        std::fs::write(root.path().join(INNO_INSTALL_MARKER), b"inno-v1").unwrap();
        assert_eq!(windows_update_layout_for(&executable), None);
        std::fs::remove_file(root.path().join(PORTABLE_MARKER)).unwrap();
        assert_eq!(
            windows_update_layout_for(&executable),
            Some(WindowsUpdateLayout::Inno(root.path().to_path_buf()))
        );

        std::fs::write(root.path().join(INNO_INSTALL_MARKER), b"invalid").unwrap();
        assert_eq!(windows_update_layout_for(&executable), None);

        std::fs::remove_file(root.path().join(INNO_INSTALL_MARKER)).unwrap();
        std::fs::write(root.path().join(PORTABLE_MARKER), b"invalid").unwrap();
        assert_eq!(windows_update_layout_for(&executable), None);
        assert_eq!(
            std::fs::read(root.path().join(".otherterm-inno-install")).unwrap(),
            b"inno-v1"
        );
        assert_eq!(
            std::fs::read(root.path().join(".otherterm-portable")).unwrap(),
            b"portable-v1"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_layout_selects_the_matching_release_package() {
        let directory = PathBuf::from(r"C:\lyrel");
        assert_eq!(
            windows_package_for_layout("26.8.2", &WindowsUpdateLayout::Inno(directory.clone()))
                .as_deref(),
            Some("lyrel-26.8.2-windows-x86_64-setup.exe")
        );
        assert_eq!(
            windows_package_for_layout("26.8.2", &WindowsUpdateLayout::Portable(directory))
                .as_deref(),
            Some("lyrel-26.8.2-windows-x86_64.zip")
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn an_all_users_inno_install_is_never_updated_in_place() {
        let all_users = PathBuf::from(r"C:\Program Files\lyrel");
        let per_user = PathBuf::from(r"C:\Users\someone\AppData\Local\Programs\lyrel");

        // The machine-hive entry names this directory: elevation would be
        // required, so lyrel declines however writable the directory looks.
        assert!(windows_inno_needs_elevation_for(
            Some(&all_users),
            &all_users,
            true
        ));
        // Inno stores the path with a trailing separator in `InstallLocation`
        // and without one in `Inno Setup: App Path`; both name one place.
        assert!(windows_inno_needs_elevation_for(
            Some(Path::new(r"C:\Program Files\lyrel\")),
            &all_users,
            true
        ));
        assert!(windows_inno_needs_elevation_for(
            Some(Path::new(r"c:\program files\LYREL")),
            &all_users,
            true
        ));

        // A per-user install on a machine that also carries an all-users one
        // updates itself: the machine entry names a different directory.
        assert!(!windows_inno_needs_elevation_for(
            Some(&all_users),
            &per_user,
            true
        ));
        assert!(!windows_inno_needs_elevation_for(None, &per_user, true));

        // No machine entry, but the directory refuses writes — a relocated or
        // pruned installation Setup could not replace either.
        assert!(windows_inno_needs_elevation_for(None, &per_user, false));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn an_all_users_inno_install_reports_the_elevation_hint() {
        let root = tempfile::tempdir().unwrap();
        let executable = root.path().join("lyrel-app.exe");
        std::fs::write(&executable, b"test app").unwrap();
        std::fs::write(root.path().join(INNO_INSTALL_MARKER), b"inno-v1").unwrap();
        let layout = windows_update_layout_for(&executable).unwrap();

        // A writable temp directory is never the all-users installation, so
        // this layout is offered the normal in-place update.
        assert_eq!(
            windows_layout_updatability(&layout),
            WindowsUpdatability::Updatable
        );

        assert_eq!(
            select_release_asset_for(Err(UpdateInstallHint::WindowsAllUsersInstall), &[]).reason,
            Some(UpdateInstallHint::WindowsAllUsersInstall)
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn an_unwritable_portable_directory_is_not_offered_an_update() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().to_path_buf();
        assert!(windows_directory_is_writable(&directory));
        assert_eq!(
            windows_layout_updatability(&WindowsUpdateLayout::Portable(directory)),
            WindowsUpdatability::Updatable
        );

        let missing = root.path().join("gone");
        assert!(!windows_directory_is_writable(&missing));
        assert_eq!(
            windows_layout_updatability(&WindowsUpdateLayout::Portable(missing)),
            WindowsUpdatability::Unsupported(UpdateInstallHint::UnsupportedWindows)
        );
    }

    /// Reads the real machine hive. Vacuous on a machine with no all-users
    /// installation; on one that has it, the value Inno actually wrote must be
    /// an absolute path and must make the decision function refuse an in-place
    /// update of that directory.
    #[cfg(target_os = "windows")]
    #[test]
    fn the_all_users_install_path_lookup_survives_this_machine() {
        let Some(path) = windows_all_users_install_path() else {
            return;
        };
        assert!(path.is_absolute(), "{}", path.display());
        assert!(
            windows_inno_needs_elevation_for(Some(&path), &path, true),
            "the installed all-users path {} was not recognised",
            path.display()
        );
    }

    /// A plan persisted by a build from before the tail-argument protocol
    /// cannot be carried out by its own staged helper: it relied on the
    /// environment, which an elevated child never inherits (#504). The plan
    /// version is what quietly drops those plans at the next launch instead
    /// of failing weirdly against a helper that does not understand its
    /// arguments.
    #[test]
    fn a_plan_from_another_protocol_version_is_not_usable() {
        let root = tempfile::tempdir().unwrap();
        let updater = root.path().join("lyrel-updater");
        std::fs::write(&updater, b"test updater").unwrap();
        let stage = root.path().join("stage");
        std::fs::create_dir(&stage).unwrap();

        let plan = |plan_version| PendingUpdate {
            version: "27.0.0".into(),
            apply_on_launch: true,
            plan_version,
            updater: updater.clone(),
            command: "install".into(),
            rest: vec![stage.join("lyrel.zip")],
            config_dir: None,
            stage: stage.clone(),
            needs_elevation: false,
            expected_sha256: None,
        };
        assert!(plan(PLAN_VERSION).is_usable());
        // Plans written before the field existed deserialize it as 0.
        assert!(!plan(0).is_usable());
        assert!(!plan(PLAN_VERSION + 1).is_usable());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn an_elevated_plan_names_every_piece_the_chain_needs() {
        let digest = "ab".repeat(32);
        let stage = PathBuf::from(r"C:\Users\someone\AppData\Local\Temp\lyrel-update-x");
        let plan = |needs_elevation, expected_sha256: Option<&str>| PendingUpdate {
            version: "27.0.0".into(),
            apply_on_launch: false,
            plan_version: PLAN_VERSION,
            updater: stage.join("lyrel-updater.exe"),
            command: "install".into(),
            // The order `prepare_windows_update` persists, from
            // `lyrel_updater::windows::InstallPlan::rest`.
            rest: vec![
                stage.join("lyrel-27.0.0-windows-x86_64-setup.exe"),
                stage.join("checksums.txt"),
                PathBuf::from("lyrel-27.0.0-windows-x86_64-setup.exe"),
                PathBuf::from(r"C:\Program Files\lyrel"),
                PathBuf::from("27.0.0"),
                stage.join("update.log"),
                stage.clone(),
            ],
            config_dir: Some(PathBuf::from(r"C:\Users\someone\.config\lyrel")),
            stage: stage.clone(),
            needs_elevation,
            expected_sha256: expected_sha256.map(str::to_string),
        };

        // A complete elevated plan reads back through the shared contract
        // (`lyrel_updater::windows::InstallPlan::parse_rest`) with every
        // piece the chain names.
        let parsed = plan(true, Some(&digest))
            .elevated_plan()
            .expect("a complete elevated plan parses");
        assert_eq!(
            parsed.installer,
            stage.join("lyrel-27.0.0-windows-x86_64-setup.exe")
        );
        assert_eq!(parsed.asset_name, "lyrel-27.0.0-windows-x86_64-setup.exe");
        assert_eq!(parsed.install_dir, PathBuf::from(r"C:\Program Files\lyrel"));
        assert_eq!(parsed.expected_version, "27.0.0");
        assert_eq!(parsed.checksums, stage.join("checksums.txt"));
        assert_eq!(parsed.log, stage.join("update.log"));
        assert_eq!(parsed.stage, stage);

        // Not flagged, or flagged but missing the digest that anchors the
        // chain's trust, is not an elevated plan at all.
        assert!(plan(false, Some(&digest)).elevated_plan().is_none());
        assert!(plan(true, None).elevated_plan().is_none());
        let mut short = plan(true, Some(&digest));
        short.rest.truncate(6);
        assert!(short.elevated_plan().is_none());
    }

    #[test]
    fn update_prompt_copy_matches_windows_and_macos_session_consequences() {
        use lyrel_ui_base::i18n::alias_translations;

        let update = AvailableUpdate {
            version: "27.0.0".into(),
            installable: true,
            install_hint: None,
            #[cfg(target_os = "windows")]
            needs_elevation: false,
            asset: None,
        };

        // Windows prompt content explicitly states running processes will end
        // and offers Install and restart vs Later (postpone).
        let win = build_update_prompt_content(UpdatePromptPlatform::Windows, &update, false);
        assert!(win.detail.contains("27.0.0"));
        assert_eq!(win.buttons.len(), 2);
        assert_eq!(win.buttons[0].label(), t(L10nKey::SettingsUpdateInstallNow));
        assert_eq!(win.buttons[1].label(), t(L10nKey::UpdateDialogLater));

        let all_locales = |key: L10nKey| {
            let mut texts = vec![t(key)];
            texts.extend(alias_translations(key));
            texts
        };

        // Verify both English and Chinese strings without mutating global locale.
        let win_all = all_locales(L10nKey::UpdateDialogDetailWindows);
        assert!(
            win_all
                .iter()
                .any(|s| s.contains("ends its running terminal processes")
                    && s.contains("/SIDE-BY-SIDE=1")),
            "Windows EN update prompt must state running processes will end: {win_all:?}"
        );
        assert!(
            win_all
                .iter()
                .any(|s| s.contains("进程") && s.contains("结束")),
            "Windows ZH update prompt must state running processes will end: {win_all:?}"
        );

        let mac = build_update_prompt_content(UpdatePromptPlatform::MacOs, &update, false);
        assert!(mac.detail.contains("27.0.0"));
        assert_eq!(mac.buttons.len(), 2);
        assert_eq!(mac.buttons[0].label(), t(L10nKey::SettingsUpdateInstallNow));
        assert_eq!(mac.buttons[1].label(), t(L10nKey::UpdateDialogLater));

        let mac_all = all_locales(L10nKey::UpdateDialogDetail);
        assert!(
            mac_all.iter().any(|s| {
                s.contains("compatible")
                    && s.contains("incompatible")
                    && s.contains("keep or restart")
            }),
            "macOS EN update prompt must state compatible/incompatible server consequence: {mac_all:?}"
        );
        assert!(
            mac_all.iter().any(|s| {
                s.contains("兼容")
                    && s.contains("不兼容")
                    && s.contains("保留")
                    && s.contains("重启")
            }),
            "macOS ZH update prompt must state compatible/incompatible server consequence: {mac_all:?}"
        );

        let install_all = all_locales(L10nKey::SettingsUpdateInstallNow);
        assert!(install_all.contains(&"Install and restart"));
        assert!(install_all.contains(&"安装并重启"));
    }

    #[gpui_kit::test]
    fn whole_window_update_prompt_postpone_and_blur_never_install(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let _lock = UPDATE_STATE_LOCK.lock().unwrap();
        let (_app, mut vcx) = crate::ui::app::test_window::harness(cx);

        let state_path = UpdateState::path().expect("config dir pinned");
        let _ = std::fs::remove_file(&state_path);

        let available = AvailableUpdate {
            version: "27.0.0".into(),
            installable: true,
            install_hint: None,
            #[cfg(target_os = "windows")]
            needs_elevation: false,
            asset: None,
        };
        let generation = vcx.update(|_window, cx| {
            update_status(cx, |status| {
                status.available = Some(available.clone());
                status.phase = UpdatePhase::Idle;
                status.check_generation += 1;
            });
            cx.global::<UpdateStatus>().check_generation
        });

        // 1. Settings pre-install prompt: postponing ("Later") must NOT install.
        vcx.update(|window, cx| confirm_install_available(window, cx));
        assert!(
            vcx.has_pending_prompt(),
            "confirm_install_available must open a pre-install prompt"
        );
        vcx.simulate_prompt_answer(t(L10nKey::UpdateDialogLater));
        vcx.run_until_parked();
        vcx.update(|_window, cx| {
            assert_eq!(cx.global::<UpdateStatus>().phase, UpdatePhase::Idle);
        });
        assert!(UpdateState::load().pending.is_none());

        // 2. Update-available dialog: postponing ("Later") records remind_after and does NOT install.
        vcx.update(|window, cx| prompt_update(&available, generation, window, cx));
        assert!(vcx.has_pending_prompt());
        vcx.simulate_prompt_answer(t(L10nKey::UpdateDialogLater));
        vcx.run_until_parked();
        vcx.update(|_window, cx| {
            assert_eq!(cx.global::<UpdateStatus>().phase, UpdatePhase::Idle);
        });
        let saved = UpdateState::load();
        assert!(saved.pending.is_none());
        assert!(
            saved.remind_after.is_some(),
            "postponing must set remind_after instead of installing"
        );

        // 3. Window blur / idle never triggers install or restart.
        vcx.update(|window, cx| window.blur(cx));
        vcx.run_until_parked();
        vcx.update(|_window, cx| {
            assert_eq!(
                cx.global::<UpdateStatus>().phase,
                UpdatePhase::Idle,
                "blur/idle must never trigger update installation"
            );
        });

        let _ = std::fs::remove_file(&state_path);
    }
}
