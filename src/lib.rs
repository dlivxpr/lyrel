mod core;
mod ui;

#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn run_next_transport_gate() -> anyhow::Result<()> {
    ui::next_terminal::transport_gate::run()
}

#[cfg(test)]
pub use lyrel_test_support::native_ssh as native_ssh_graphics_fixture;

#[cfg(feature = "native-markdown-tests")]
mod native_markdown;

/// 在进程主线程上运行真实字体 Markdown consumer。
#[cfg(feature = "native-markdown-tests")]
pub fn run_native_markdown_tests(cases: Vec<NativeCase>) -> std::process::ExitCode {
    native_markdown::main(cases, "native_markdown")
}

#[cfg(feature = "native-markdown-tests")]
#[doc(hidden)]
pub use native_markdown::Case as NativeCase;

/// Run fixture-backed native terminal cases supplied by the test binary.
#[cfg(feature = "native-markdown-tests")]
#[doc(hidden)]
pub fn run_native_terminal_tests(cases: Vec<NativeCase>) -> std::process::ExitCode {
    native_markdown::main(cases, "native_terminal")
}

#[cfg(feature = "native-markdown-tests")]
#[doc(hidden)]
pub fn init_native_terminal_test(cx: &mut App) {
    register_bundled_fonts(cx);
    gpui_kit::component::init(cx);
    cx.set_global(lyrel_ui_base::config::Config::default());
}

#[cfg(test)]
pub(crate) mod terminal_tests;

use crate::ui::assets::Assets;
use crate::ui::keymap;
use crate::ui::notification_history::NotificationWindowExt as _;
use gpui_kit::*;
use lyrel_ui_base::config::Config;

fn register_bundled_fonts(cx: &mut App) {
    use std::borrow::Cow;
    let fonts = vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/hack/Hack-Regular.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/hack/Hack-Bold.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/hack/Hack-Italic.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/hack/Hack-BoldItalic.ttf").as_slice()),
    ];
    if let Err(e) = cx.text_system().add_fonts(fonts) {
        log::warn!("failed to register bundled Hack fonts: {e}");
    }
}

fn spawn_config_watcher(cx: &mut App) {
    use notify::{RecursiveMode, Watcher};

    let Some(config_file) = lyrel_foundation::core::config::config_path("config.json") else {
        return;
    };
    let Some(dir) = lyrel_foundation::core::config::config_dir_path() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);

    const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(200);

    let (tx, rx) = smol::channel::unbounded::<()>();
    let watched_file = config_file.clone();
    let handler = move |res: notify::Result<notify::Event>| {
        let Ok(event) = res else { return };
        // A reload re-reads the file, and on Linux reading it is itself an
        // event — see `lyrel_host::is_content_change`.
        if !lyrel_host::is_content_change(&event.kind) {
            return;
        }
        // The saved SSH hosts live beside config.json in a file of their own
        // (#911), and a hand edit there has to land the same way.
        let hit = event.paths.iter().any(|p| {
            p.file_name() == watched_file.file_name()
                || p.file_name()
                    == Some(std::ffi::OsStr::new(
                        lyrel_foundation::core::config::SERVERS_FILE,
                    ))
                || is_theme_file(p)
        });
        if hit {
            let _ = tx.try_send(());
        }
    };

    let mut watcher = match notify::recommended_watcher(handler) {
        Ok(w) => w,
        Err(e) => {
            log::warn!("config hot-reload disabled: failed to create watcher: {e}");
            return;
        }
    };
    if let Err(e) = watcher.watch(&dir, RecursiveMode::Recursive) {
        log::warn!(
            "config hot-reload disabled: failed to watch {}: {e}",
            dir.display()
        );
        return;
    }
    Box::leak(Box::new(watcher));

    cx.spawn(async move |cx| {
        // One toast per breakage rather than one per write: this watcher also
        // fires for every theme file, so a config.json left broken would
        // otherwise re-announce itself on each of them. Cleared by the load
        // that parses, so a second breakage speaks up again.
        let mut announced = false;
        while rx.recv().await.is_ok() {
            cx.background_executor().timer(DEBOUNCE).await;
            while rx.try_recv().is_ok() {}

            cx.update(|cx| {
                apply_reloaded_config(cx, Config::load_with_outcome(), &mut announced);
            });
        }
    })
    .detach();
}

/// One watcher tick, once the debounce is out: what a reload does to the
/// running app.
///
/// `announced` is the one-toast-per-breakage latch, which lives across ticks
/// in the watcher. Returns whether the keymap was rebuilt — the watcher has no
/// use for that; it is how a test asks which branch ran.
fn apply_reloaded_config(
    cx: &mut App,
    load: (Config, lyrel_ui_base::config::LoadOutcome),
    announced: &mut bool,
) -> bool {
    let (config, outcome) = load;
    if outcome.failed() {
        // Keep the settings the app is running on: swapping the stand-in
        // defaults in would flash the whole UI onto defaults, and the load
        // already parked the broken file beside the original. It reloads
        // itself the moment the file parses again.
        if !*announced {
            *announced = true;
            notify_config_load_failed(cx, outcome, false);
        }
        // The theme files this same watcher covers must keep hot-reloading: a
        // typo in config.json is no reason for theme editing to go dead until
        // the app restarts. They read the global config, which is deliberately
        // still the one the app is running on.
        reload_themes(cx);
        cx.refresh_windows();
        return false;
    }
    *announced = false;
    // The keymap is rebuilt only when a binding actually moved. This watcher
    // fires for every write under the config dir — including the app's own
    // `save()`, which a sidebar drag or a palette open triggers — so reloading
    // bindings on each tick would rebuild the whole keymap for nothing, and
    // (before `rebind` cleared first) leak a full table per tick (#548).
    // Read past the early return above: a load that failed leaves the global
    // alone, so there is nothing to compare and the user's keys stay in the
    // keymap the app is dispatching on.
    let keymap_before = crate::ui::keymap::keybinding_config(cx);
    // Explorer's verbs live in the registry rather than in this process, so a
    // hand-edited `gui_language` leaves them behind unless something restates
    // them. Gated on the language actually moving, for the same reason the
    // keymap below is: this watcher fires on every config write, and a sidebar
    // drag has no business touching the registry.
    let language_changed = cx.global::<Config>().gui_language != config.gui_language;
    let motion_changed = cx.global::<Config>().motion_preference != config.motion_preference;
    if language_changed {
        lyrel_ui_base::i18n::set_locale(&config.gui_language);
    }
    cx.set_global(config);
    if motion_changed {
        crate::ui::motion::apply(cx);
    }
    reload_themes(cx);
    crate::ui::theme::apply_cursor_hide_mode(cx);
    // The menu bar is built once from the current locale, so editing
    // gui_language by hand has to rebuild it the same way the in-app language
    // picker does.
    crate::ui::theme::set_menus(cx);
    if language_changed {
        crate::core::explorer_context_menu::refresh_labels();
    }
    crate::ui::windows::WindowRegistry::refresh_locale(cx, None);
    // `custom_shells` is only ever hand-edited, so this file is the one place
    // it can change from — and the inventory that carries it to the new-tab
    // menu is cached per window.
    crate::ui::windows::WindowRegistry::refresh_shells(cx);
    let config_snapshot = cx.global::<Config>().clone();
    if cx.has_global::<crate::ui::tray::TrayState>() {
        let show_tray = config_snapshot.show_tray_icon;
        cx.update_global::<crate::ui::tray::TrayState, _>(|tray, _| {
            tray.set_enabled(show_tray);
        });
    }
    for (_, weak_app) in crate::ui::windows::WindowRegistry::open_windows(cx) {
        if let Some(app) = weak_app.upgrade() {
            app.update(cx, |app, cx| app.apply_config(&config_snapshot, cx));
        }
    }
    // A hand-edited keybinding shows up in the settings list off the live
    // global immediately; without this it never reaches the keymap gpui
    // actually dispatches against, so the key looks bound and does nothing
    // until restart. Gated on the triple so an unrelated save does not churn
    // it.
    let rebound = crate::ui::keymap::keybinding_config(cx) != keymap_before;
    if rebound {
        crate::ui::keymap::rebind(cx);
    }
    cx.refresh_windows();
    rebound
}

fn is_theme_file(p: &std::path::Path) -> bool {
    p.parent().and_then(|d| d.file_name()) == Some(std::ffi::OsStr::new("themes"))
        && p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
            e.eq_ignore_ascii_case("yaml")
                || e.eq_ignore_ascii_case("yml")
                || e.eq_ignore_ascii_case("itermcolors")
        })
}

/// Re-reads what the theme files on disk say. The config watcher covers the
/// themes directory too, so this has to run even when config.json itself did
/// not load — editing a theme cannot go dead because of a typo elsewhere.
fn reload_themes(cx: &mut App) {
    lyrel_ui_base::presets::load_registry(cx);
    crate::ui::theme::apply_theme(None, cx);
}

/// Says out loud that config.json did not load and, when there is one, where
/// its contents were parked. Without this the symptom is "my settings are
/// gone" (startup) or "my edit did nothing" (reload) — both read as data loss,
/// and neither points at the file that needs fixing.
fn notify_config_load_failed(
    cx: &mut App,
    outcome: lyrel_ui_base::config::LoadOutcome,
    startup: bool,
) {
    use lyrel_ui_base::config::LoadOutcome;
    use lyrel_ui_base::i18n::L10nKey;

    // Only an unparseable file leaves a copy behind; an unreadable one had
    // nothing to copy, so it must not send the user after a `.corrupt` file
    // that was never written.
    let key = match (outcome, startup) {
        (LoadOutcome::Unreadable, true) => L10nKey::ConfigUnreadableStartup,
        (LoadOutcome::Unreadable, false) => L10nKey::ConfigUnreadableReload,
        (_, true) => L10nKey::ConfigQuarantinedStartup,
        (_, false) => L10nKey::ConfigQuarantinedReload,
    };
    let Some(workspace) = crate::ui::windows::WindowRegistry::most_recent(cx) else {
        return;
    };
    let Some(handle) = crate::ui::windows::WindowRegistry::window_for(cx, workspace) else {
        return;
    };
    let _ = handle.update(cx, |_, window, cx| {
        window.notify_app(lyrel_ui_base::i18n::t(key), cx);
    });
}

fn strip_os_arg_prefix(arg: &std::ffi::OsStr, prefix: &str) -> Option<std::ffi::OsString> {
    let suffix = arg.as_encoded_bytes().strip_prefix(prefix.as_bytes())?;
    // SAFETY: `prefix` is ASCII and is removed only from the beginning of an
    // existing platform-encoded OsStr. ASCII bytes are self-synchronizing in
    // Windows WTF-8 and Unix byte strings, so the suffix keeps valid encoding.
    Some(unsafe { std::ffi::OsString::from_encoded_bytes_unchecked(suffix.to_vec()) })
}

fn config_dir_from(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    while let Some(arg) = args.next() {
        if let Some(path) = strip_os_arg_prefix(&arg, "--config-dir=") {
            return Some(path.into());
        }
        if arg == std::ffi::OsStr::new("--config-dir") {
            return args.next().map(Into::into);
        }
    }
    None
}

fn apply_config_dir_arg(args: &[std::ffi::OsString]) {
    if let Some(path) = config_dir_from(args.iter().cloned()) {
        lyrel_foundation::core::config::set_config_dir(path);
    }
}

pub(crate) fn safe_mode_from(mut args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    args.any(|arg| arg == std::ffi::OsStr::new("--safe-mode"))
}

pub(crate) fn shot_options_from(
    args: &[std::ffi::OsString],
) -> Option<anyhow::Result<crate::ui::shell_layout::OffscreenShotOptions>> {
    if !args.iter().any(|arg| arg == std::ffi::OsStr::new("--shot")) {
        return None;
    }
    let mut out = None::<std::path::PathBuf>;
    let mut layout = None::<String>;
    let mut width = 1280u32;
    let mut height = 800u32;
    let mut config_dir = None::<std::path::PathBuf>;
    let mut safe_mode = false;
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == std::ffi::OsStr::new("--safe-mode") {
            safe_mode = true;
        } else if let Some(val) = strip_os_arg_prefix(arg, "--out=") {
            out = Some(val.into());
        } else if arg == std::ffi::OsStr::new("--out") {
            i += 1;
            out = args.get(i).map(Into::into);
        } else if let Some(val) = strip_os_arg_prefix(arg, "--layout=") {
            layout = val.to_str().map(str::to_owned);
        } else if arg == std::ffi::OsStr::new("--layout") {
            i += 1;
            layout = args.get(i).and_then(|v| v.to_str().map(str::to_owned));
        } else if let Some(val) = strip_os_arg_prefix(arg, "--width=") {
            if let Some(Ok(parsed)) = val.to_str().map(str::parse::<u32>) {
                width = parsed;
            }
        } else if arg == std::ffi::OsStr::new("--width") {
            i += 1;
            if let Some(Ok(parsed)) = args.get(i).and_then(|v| v.to_str()).map(str::parse::<u32>) {
                width = parsed;
            }
        } else if let Some(val) = strip_os_arg_prefix(arg, "--height=") {
            if let Some(Ok(parsed)) = val.to_str().map(str::parse::<u32>) {
                height = parsed;
            }
        } else if arg == std::ffi::OsStr::new("--height") {
            i += 1;
            if let Some(Ok(parsed)) = args.get(i).and_then(|v| v.to_str()).map(str::parse::<u32>) {
                height = parsed;
            }
        } else if let Some(val) = strip_os_arg_prefix(arg, "--config-dir=") {
            config_dir = Some(val.into());
        } else if arg == std::ffi::OsStr::new("--config-dir") {
            i += 1;
            config_dir = args.get(i).map(Into::into);
        }
        i += 1;
    }
    let Some(out) = out else {
        return Some(Err(anyhow::anyhow!("--shot requires --out <path>")));
    };
    Some(Ok(crate::ui::shell_layout::OffscreenShotOptions {
        out,
        layout,
        width,
        height,
        config_dir,
        safe_mode,
    }))
}

fn open_path_from(
    mut args: impl Iterator<Item = std::ffi::OsString>,
) -> Option<std::path::PathBuf> {
    while let Some(arg) = args.next() {
        if let Some(path) = strip_os_arg_prefix(&arg, "--open-path=") {
            return Some(path.into());
        }
        if arg == std::ffi::OsStr::new("--open-path") {
            return args.next().map(Into::into);
        }
    }
    None
}

/// `Some(true)` to register the Explorer verbs, `Some(false)` to remove them.
fn explorer_menu_action_from(args: &[std::ffi::OsString]) -> Option<bool> {
    args.iter().find_map(|arg| match arg.as_os_str() {
        a if a == std::ffi::OsStr::new("--register-explorer-menu") => Some(true),
        a if a == std::ffi::OsStr::new("--unregister-explorer-menu") => Some(false),
        _ => None,
    })
}

/// Offers an explicit launch request to an already running local GUI.
///
/// The dispatcher is injected so the startup decision can be tested without
/// opening a real daemon connection. Only an explicit `Bool(true)` means the
/// request reached a GUI; every other response keeps the current app alive so
/// it can perform the normal first-window startup. A pathless request asks the
/// GUI to surface itself — restore its most recent workspace, or activate the
/// window it already has — which is what lets a second launch hand the tray
/// its window back instead of opening a second process.
/// Resolves the local Next runtime state directory (`$LYREL_NEXT_STATE_DIR`,
/// or `<config_dir>/next-terminal` / `<config_dir>/next`).
fn next_runtime_state_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("LYREL_NEXT_STATE_DIR")
        && !dir.is_empty()
    {
        return Some(std::path::PathBuf::from(dir));
    }
    let cfg = lyrel_foundation::core::config::config_dir_path()?;
    for name in ["next-terminal", "next"] {
        let candidate = cfg.join(name);
        if candidate.join("terminal-runtime-v2.json").exists() {
            return Some(candidate);
        }
    }
    Some(cfg.join("next-terminal"))
}

fn next_runtime_endpoint_missing() -> bool {
    let Some(dir) = next_runtime_state_dir() else {
        return true;
    };
    !dir.join("terminal-runtime-v2.json").exists()
}

/// Forward a single-instance launch / open-path request to an existing desktop
/// window through `lyrel-runtime`.
fn forward_open_path_with(
    open_path: Option<&std::path::Path>,
    runtime_gone: impl FnOnce() -> bool,
    dispatch: impl FnOnce(Option<String>) -> anyhow::Result<bool>,
) -> bool {
    if runtime_gone() {
        return false;
    }

    let wire_path = match open_path {
        None => None,
        Some(path) => {
            let path = if path.is_absolute() {
                path.to_path_buf()
            } else {
                match std::env::current_dir() {
                    Ok(current_dir) => current_dir.join(path),
                    Err(error) => {
                        log::debug!("could not resolve the relative GUI open path: {error}");
                        return false;
                    }
                }
            };

            // Keep the native PathBuf in this process. Returning false
            // continues normal startup, which opens the path without crossing
            // the protocol.
            let Some(wire_path) = path.to_str().map(str::to_owned) else {
                log::debug!("the explicit GUI open path is not valid UTF-8; opening it locally");
                return false;
            };
            Some(wire_path)
        }
    };

    match dispatch(wire_path) {
        Ok(true) => true,
        Ok(false) => false,
        Err(error) => {
            log::debug!("the early GuiOpen request was not delivered: {error}");
            false
        }
    }
}

/// Uses a transient `PushClient` connection (without `SubscribeAppEvents`) so
/// this short probe asks the running desktop GUI to open the requested folder
/// without registering itself as an app-event receiver.
fn forward_open_path(open_path: Option<&std::path::Path>) -> bool {
    forward_open_path_with(open_path, next_runtime_endpoint_missing, |path| {
        let dir = next_runtime_state_dir()
            .ok_or_else(|| anyhow::anyhow!("no Next runtime state directory"))?;
        let mut client = lyrel_client::PushClient::connect(&dir)?;
        client.gui_open(path, None, None)
    })
}

#[derive(Debug, PartialEq, Eq)]
struct ParsedBrowserOpen {
    url: String,
    workspace: Option<uuid::Uuid>,
    block: Option<uuid::Uuid>,
    json: bool,
}

fn parse_browser_open_args(args: &[String]) -> Result<ParsedBrowserOpen, String> {
    let mut url: Option<String> = None;
    let mut workspace: Option<uuid::Uuid> = None;
    let mut block: Option<uuid::Uuid> = None;
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--workspace" | "--ws" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--workspace requires a UUID".to_string())?;
                workspace = Some(
                    uuid::Uuid::parse_str(value.trim())
                        .map_err(|_| format!("invalid workspace UUID '{value}'"))?,
                );
            }
            "--block" => {
                i += 1;
                let value = args
                    .get(i)
                    .ok_or_else(|| "--block requires a UUID".to_string())?;
                block = Some(
                    uuid::Uuid::parse_str(value.trim())
                        .map_err(|_| format!("invalid block UUID '{value}'"))?,
                );
            }
            "--pane" | "--client" => {
                // Accepted for backwards compatibility with older wrapper invocations.
                i += 1;
                if i >= args.len() {
                    return Err(format!("{} requires a value", args[i - 1]));
                }
            }
            arg if arg.starts_with("--workspace=") => {
                let value = &arg["--workspace=".len()..];
                workspace = Some(
                    uuid::Uuid::parse_str(value.trim())
                        .map_err(|_| format!("invalid workspace UUID '{value}'"))?,
                );
            }
            arg if arg.starts_with("--block=") => {
                let value = &arg["--block=".len()..];
                block = Some(
                    uuid::Uuid::parse_str(value.trim())
                        .map_err(|_| format!("invalid block UUID '{value}'"))?,
                );
            }
            arg if arg.starts_with("--pane=") || arg.starts_with("--client=") => {}
            "--" => {
                if let Some(rest) = args.get(i + 1)
                    && url.is_none()
                {
                    url = Some(rest.clone());
                }
                break;
            }
            arg if arg.starts_with('-') => {
                return Err(format!("unknown flag: {arg}"));
            }
            other => {
                if url.is_none() {
                    url = Some(other.to_string());
                }
            }
        }
        i += 1;
    }

    let raw_url =
        url.ok_or_else(|| "usage: browser-open <http(s)://url> [--workspace <uuid>]".to_string())?;
    let trimmed = raw_url.trim();
    let normalized =
        if let Some(loopback) = lyrel_foundation::core::web::parse_loopback_url(trimmed) {
            loopback.normalized()
        } else if lyrel_foundation::core::web::is_preview_address(trimmed) {
            trimmed.to_string()
        } else {
            return Err(format!(
                "unsupported URL '{trimmed}' — browser hand-off requires an http(s):// URL"
            ));
        };

    if workspace.is_none() {
        workspace = std::env::var("LYREL_WS")
            .ok()
            .and_then(|v| uuid::Uuid::parse_str(v.trim()).ok());
    }
    if block.is_none() {
        block = std::env::var("LYREL_BLOCK_ID")
            .ok()
            .and_then(|v| uuid::Uuid::parse_str(v.trim()).ok());
    }

    Ok(ParsedBrowserOpen {
        url: normalized,
        workspace,
        block,
        json,
    })
}

fn run_next_browser_open(args: &[String]) -> i32 {
    let parsed = match parse_browser_open_args(args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("lyrel browser-open: {e}");
            return 1;
        }
    };
    let Some(dir) = next_runtime_state_dir() else {
        eprintln!("lyrel browser-open: unable to locate Next runtime state directory");
        return 1;
    };
    let delivered = match lyrel_client::PushClient::connect(&dir).and_then(|mut client| {
        client.browser_open(parsed.workspace, parsed.block, parsed.url.clone())
    }) {
        Ok(delivered) => delivered,
        Err(err) => {
            eprintln!("lyrel browser-open: {err:#}");
            return 1;
        }
    };
    if parsed.json {
        println!(
            "{}",
            serde_json::json!({
                "url": parsed.url,
                "workspace": parsed.workspace,
                "block": parsed.block,
                "delivered": delivered,
            })
        );
    }
    if delivered {
        0
    } else {
        eprintln!("lyrel browser-open: no desktop window is attached to receive the URL");
        1
    }
}

fn map_hook_event_to_lifecycle(event: &str) -> (lyrel_wire::agent::BlockActivityState, bool) {
    use lyrel_wire::agent::BlockActivityState;
    match event.trim().to_ascii_lowercase().as_str() {
        "stop"
        | "turn-complete"
        | "turn-completed"
        | "after-agent-response"
        | "task-complete"
        | "idle"
        | "done" => (BlockActivityState::Done, true),
        "notification" | "permission-request" | "question-asked" | "blocked" | "waiting"
        | "needs-input" => (BlockActivityState::Blocked, false),
        "error" | "failed" | "tool-error" => (BlockActivityState::Error, false),
        "session-end" | "exit" | "exited" => (BlockActivityState::Exited, false),
        _ => (BlockActivityState::Working, false),
    }
}

/// Forwards an external agent hook callback (`lyrel-app agent-hook <agent> <event>`)
/// into `lyrel-runtime`'s authoritative lifecycle state machine via `AgentRequest::ReportHook`.
pub fn run_next_agent_hook_with(
    agent: &str,
    event: &str,
    stdin_json: &str,
    state_dir: Option<&std::path::Path>,
    block_id: Option<uuid::Uuid>,
) -> Option<&'static str> {
    let passive_stdout = if agent == "antigravity" {
        let upstream =
            lyrel_foundation::core::agent_hooks::antigravity_upstream_event(event, stdin_json);
        Some(lyrel_foundation::core::agent_hooks::antigravity_response(
            &upstream,
        ))
    } else {
        None
    };

    let Some(effective) =
        lyrel_foundation::core::agent_hooks::effective_event(agent, event, stdin_json)
    else {
        return passive_stdout;
    };

    let payload =
        lyrel_foundation::core::agent_hooks::build_hook_payload(agent, effective, stdin_json);
    let message = payload
        .get("message")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    let exit_code = payload
        .get("exit_code")
        .and_then(|v| v.as_i64())
        .and_then(|n| i32::try_from(n).ok());
    let (state, turn_completed) = map_hook_event_to_lifecycle(effective);

    let target_block = block_id.or_else(|| {
        std::env::var("LYREL_BLOCK_ID")
            .ok()
            .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok())
            .or_else(|| {
                std::env::var("LYREL_TERMINAL_ID")
                    .ok()
                    .and_then(|raw| uuid::Uuid::parse_str(raw.trim()).ok())
            })
    });
    let dir = state_dir
        .map(std::path::Path::to_path_buf)
        .or_else(next_runtime_state_dir);

    if let (Some(block_id), Some(dir)) = (target_block, dir)
        && let Ok(mut client) = lyrel_client::PushClient::connect(&dir)
    {
        let _ = client.report_hook(block_id, state, message, exit_code, turn_completed);
    }

    passive_stdout
}

fn run_next_agent_hook(args: &[std::ffi::OsString]) {
    use std::io::Read as _;
    let Some(agent) = args.get(1).and_then(|a| a.to_str()) else {
        return;
    };
    let Some(event) = args.get(2).and_then(|a| a.to_str()) else {
        return;
    };
    let mut stdin_json = String::new();
    let _ = std::io::stdin()
        .take(256 * 1024)
        .read_to_string(&mut stdin_json);
    if let Some(reply) = run_next_agent_hook_with(agent, event, &stdin_json, None, None) {
        print!("{reply}");
    }
}

fn spawn_next_app_events_listener(cx: &mut gpui_kit::App) {
    let Some(state_dir) = next_runtime_state_dir() else {
        return;
    };
    let (tx, rx) = smol::channel::unbounded::<lyrel_wire::push::WorkspaceEvent>();
    std::thread::Builder::new()
        .name("next-app-events".into())
        .spawn(move || {
            loop {
                match lyrel_client::PushClient::connect(&state_dir) {
                    Ok(mut client) => {
                        if let Err(err) = client.subscribe_app_events() {
                            log::debug!("next app-events subscribe failed: {err:#}");
                            std::thread::sleep(std::time::Duration::from_secs(1));
                            continue;
                        }
                        loop {
                            match client.next(std::time::Duration::from_millis(250)) {
                                Ok(Some(lyrel_client::PushNotice::WorkspaceEvent(ev))) => {
                                    if tx.try_send(ev).is_err() {
                                        return;
                                    }
                                }
                                Ok(_) => {}
                                Err(err) => {
                                    log::debug!("next app-events stream disconnected: {err:#}");
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => {}
                }
                if tx.is_closed() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        })
        .ok();

    cx.spawn(async move |cx| {
        while let Ok(event) = rx.recv().await {
            let _ = cx.update(|cx| dispatch_next_app_event(event, cx));
        }
    })
    .detach();
}

fn dispatch_next_app_event(event: lyrel_wire::push::WorkspaceEvent, cx: &mut gpui_kit::App) {
    use lyrel_wire::push::WorkspaceEvent;
    match event {
        WorkspaceEvent::GuiOpen {
            workspace: Some(remote_workspace),
            machine: Some(machine),
            ..
        } => {
            if let Ok(ws) = remote_workspace
                .to_string()
                .parse::<lyrel_foundation::core::session::WorkspaceId>()
            {
                crate::ui::windows::open_remote_workspace_from_cli(cx, &machine, ws);
            }
        }
        WorkspaceEvent::GuiOpen {
            workspace: Some(workspace),
            ..
        } => {
            if let Ok(ws) = workspace
                .to_string()
                .parse::<lyrel_foundation::core::session::WorkspaceId>()
            {
                crate::ui::windows::open_named_workspace_from_cli(cx, ws);
            }
        }
        WorkspaceEvent::GuiOpen { path, .. } => {
            crate::ui::windows::open_from_cli(cx, path.map(std::path::PathBuf::from));
        }
        WorkspaceEvent::BrowserOpen {
            workspace: _,
            block: _,
            url,
        } => {
            crate::ui::windows::open_browser_url(cx, url);
        }
        WorkspaceEvent::Preview {
            workspace: _,
            block: _,
            url,
            file,
        } => {
            if !url.is_empty() {
                crate::ui::windows::open_browser_url(cx, url);
            } else if let Some(file) = file {
                crate::ui::windows::deliver_open_path(cx, Some(std::path::PathBuf::from(file)));
            }
        }
        WorkspaceEvent::LayoutUpdated { .. } => {}
    }
}

#[cfg(unix)]
fn merge_paths(primary: &str, secondary: &str) -> String {
    let mut seen = std::collections::HashSet::new();
    primary
        .split(':')
        .chain(secondary.split(':'))
        .filter(|p| !p.is_empty() && seen.insert(*p))
        .collect::<Vec<_>>()
        .join(":")
}

/// Brackets the PATH in the probe's output. An interactive rc prints what it
/// likes — a greeting above, an exit hook below — so neither the whole output
/// nor any one line of it can be trusted to be the PATH.
#[cfg(unix)]
const PATH_MARKER: &str = "__LYREL_PATH__";

/// How long startup waits on the user's rc files before giving up on them.
#[cfg(unix)]
const PATH_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// The PATH between the first pair of markers, or `None` until both are in.
#[cfg(unix)]
fn path_from_shell_output(out: &[u8]) -> Option<String> {
    let out = String::from_utf8_lossy(out);
    let (_, rest) = out.split_once(PATH_MARKER)?;
    let (path, _) = rest.split_once(PATH_MARKER)?;
    Some(path.trim().to_string())
}

/// Runs the probe and returns the PATH as soon as the closing marker arrives,
/// without waiting for EOF: an rc that backgrounds a daemon hands it our
/// stdout, and the pipe then never closes. Past the timeout the shell is
/// killed and startup goes on with the PATH it has.
#[cfg(unix)]
fn read_path_from_shell(shell: &str, args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut child = match Command::new(shell)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            log::warn!("failed to spawn login shell {shell} for PATH: {e}");
            return None;
        }
    };
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
            }
            if let Some(path) = path_from_shell_output(&out) {
                let _ = tx.send(Some(path));
                return;
            }
        }
        let _ = tx.send(None);
    });
    let path = match rx.recv_timeout(PATH_PROBE_TIMEOUT) {
        Ok(path) => path,
        Err(_) => {
            log::warn!(
                "login shell {shell} did not report PATH within {PATH_PROBE_TIMEOUT:?}; \
                 continuing without it"
            );
            let _ = child.kill();
            None
        }
    };
    if path.is_none() {
        let _ = child.kill();
    }
    // Reap off the startup path: after the marker the shell may still be
    // running exit hooks, and none of them is worth a delay here.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    path
}

#[cfg(unix)]
fn enrich_path_from_login_shell() {
    let shell = lyrel_foundation::core::shells::login_shell();
    let fish = crate::core::shell_quote::shell_base_name(&shell).eq_ignore_ascii_case("fish");
    let cmd = if fish {
        format!("printf '{PATH_MARKER}%s{PATH_MARKER}' (string join ':' $PATH)")
    } else {
        format!("printf '{PATH_MARKER}%s{PATH_MARKER}' \"$PATH\"")
    };
    // A pane gets an interactive shell, and for zsh/bash that is the only one
    // that reads `.zshrc` / `.bashrc` — where most people put their PATH. A
    // login shell alone reads `.zprofile` / `.bash_profile` and quietly hands
    // back the GUI's own bare PATH, so half the tools on `PATH` in a terminal
    // do not exist as far as this app is concerned. fish reads its config in
    // every mode; `-i` without a tty only makes it complain on stderr.
    let args: Vec<&str> = if fish {
        vec!["-l", "-c", &cmd]
    } else {
        vec!["-i", "-l", "-c", &cmd]
    };
    let Some(login_path) = read_path_from_shell(&shell, &args) else {
        return;
    };
    if login_path.is_empty() {
        return;
    }
    let merged = merge_paths(&login_path, &std::env::var("PATH").unwrap_or_default());
    unsafe { std::env::set_var("PATH", merged) };
}

#[cfg(target_os = "macos")]
fn set_dock_icon_for_bare_binary() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let bundled = std::env::current_exe().is_ok_and(|p| {
        p.components()
            .any(|c| c.as_os_str().to_string_lossy().ends_with(".app"))
    });
    if bundled {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    static ICON_PNG: &[u8] = include_bytes!("../assets/app-icon.png");
    let data = NSData::with_bytes(ICON_PNG);
    if let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) {
        unsafe {
            NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image));
        }
    }
}

/// macOS: lyrel's `font_thicken` switch rides into the app on the platform
/// wrapper (`ui::platform`), which injects it into glyph rasterization —
/// gpui asks the text system for a dilation per glyph color, and the answer
/// keys the sprite cache and feeds `rasterize_glyph`. Pinning
/// `AppleFontSmoothing` to `0` for the process instead (which is how this
/// used to be done) reached AppKit as well: the menus, alerts and every other
/// natively drawn string lost their smoothing (#1119). Baked in at launch,
/// before any text is drawn; a change made in Settings waits for the next
/// one.
#[cfg(target_os = "macos")]
fn platform_application(font_thicken: bool) -> Application {
    crate::ui::platform::application(font_thicken)
}

#[cfg(not(target_os = "macos"))]
fn platform_application(_font_thicken: bool) -> Application {
    gpui_kit::platform::application()
}

/// Delivers Finder document opens and LaunchServices URL opens after gpui has
/// created the application. The native callback queues requests; UI state is
/// then changed on gpui's application loop.
fn handle_external_opens(urls: Vec<String>, cx: &mut App) {
    use crate::core::default_terminal::{ExternalOpen, parse_open_url};

    for raw in urls {
        let request = match parse_open_url(&raw) {
            Ok(request) => request,
            Err(error) => {
                log::warn!("ignored external open request {raw:?}: {error}");
                continue;
            }
        };
        match request {
            ExternalOpen::Folder(path) => crate::ui::windows::open_from_cli(cx, Some(path)),
            ExternalOpen::Runnable(path) => {
                let Some(parent) = path.parent().map(std::path::Path::to_path_buf) else {
                    log::warn!(
                        "ignored runnable without a parent directory: {}",
                        path.display()
                    );
                    continue;
                };
                let command =
                    crate::core::shell_quote::quote_for_shell(&path.to_string_lossy(), None);
                crate::ui::windows::run_local_command(cx, parent, command);
            }
            ExternalOpen::Ssh(ssh) => crate::ui::windows::quick_connect_from_url(cx, ssh),
            ExternalOpen::ManPage { section, page } => {
                let mut command = String::from("man");
                for argument in section.iter().chain(std::iter::once(&page)) {
                    command.push(' ');
                    command.push_str(&crate::core::shell_quote::quote_for_shell(argument, None));
                }
                crate::ui::windows::run_local_command(cx, std::env::temp_dir(), command);
            }
        }
    }
}

fn isolate_updated_legacy_config() {
    use lyrel_foundation::core::config;
    let Some(source) = std::env::var_os("LYREL_CONFIG_DIR").map(std::path::PathBuf::from) else {
        return;
    };
    let next = if config::legacy_default_config_dir().as_deref() == Some(source.as_path()) {
        config::default_config_dir()
    } else {
        std::env::current_exe().ok().and_then(|exe| {
            let directory = exe.parent()?;
            (config::portable_data_dir(directory).as_deref() == Some(source.as_path()))
                .then(|| directory.join("data-next-v1"))
        })
    };
    if let Some(next) = next {
        config::set_config_dir(next);
    }
}

/// 启动桌面应用，保留平台初始化与进程级命令处理。
pub fn run() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "windows")]
    if args.as_slice() == [std::ffi::OsStr::new("-Embedding")] {
        lyrel_terminal::desktop_notification::windows_toast::run_embedding();
        return;
    }
    #[cfg(target_os = "windows")]
    if args.as_slice() == [std::ffi::OsStr::new("--retire-conpty")] {
        crate::core::update::retire_conpty();
        return;
    }
    {
        if args.first().map(std::ffi::OsString::as_os_str)
            == Some(std::ffi::OsStr::new("agent-hook"))
        {
            run_next_agent_hook(&args);
            return;
        }
        if args.first().map(std::ffi::OsString::as_os_str)
            == Some(std::ffi::OsStr::new("browser-open"))
        {
            let rest: Vec<String> = args
                .iter()
                .skip(1)
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            let code = run_next_browser_open(&rest);
            std::process::exit(code);
        }
    }

    // A v0.5.x updater passes its effective configuration directory to the
    // replacement GUI. Keep the newly installed GUI off the old default or
    // portable directory, even when the helper inherited that override.
    let update_health_file = args.windows(2).find_map(|pair| {
        (pair[0] == lyrel_updater::HEALTH_FILE_ARG).then(|| std::path::PathBuf::from(&pair[1]))
    });
    if update_health_file.is_some() && config_dir_from(args.iter().cloned()).is_none() {
        isolate_updated_legacy_config();
    }
    apply_config_dir_arg(&args);
    // Parsed before reading any user layout (`~/.config/lyrel/layouts/*.json`)
    // or plugin (`~/.config/lyrel/plugins/`): Safe Mode mounts the compiled-in
    // default layout, shows a persistent recovery banner, writes only to
    // `recovery-state.json`, and never mutates user config.
    let safe_mode = safe_mode_from(args.iter().cloned());

    let role = "gui";
    crate::core::crash::install(role);
    crate::core::logfile::install(role);

    // The Windows installer owns the Explorer context menu: a task checkbox
    // runs these, and the uninstaller always runs the unregister half. Keeping
    // the registry shape in `explorer_context_menu` rather than in the .iss
    // means the installer and the running app can never disagree about it.
    // Handled after the log file is open, because a GUI-subsystem process has
    // no console to report a failure on and Inno does not surface exit codes:
    // the log is the only place the reason can survive.
    if let Some(register) = explorer_menu_action_from(&args) {
        let result = if register {
            // The verb labels are localized, and this process stops at the
            // `return` below — it never reaches the `set_locale` on the GUI
            // path. Without this read every install would write English
            // entries, whatever language the user runs lyrel in.
            lyrel_ui_base::i18n::set_locale(&Config::load().gui_language);
            crate::core::explorer_context_menu::register()
        } else {
            crate::core::explorer_context_menu::unregister()
        };
        if let Err(error) = result {
            log::error!("the Explorer context-menu update failed: {error}");
            std::process::exit(1);
        }
        return;
    }

    if let Some(shot_res) = shot_options_from(&args) {
        match shot_res.and_then(|opts| crate::ui::shell_layout::render_offscreen_shot(&opts)) {
            Ok(report) => {
                if let Ok(json) = serde_json::to_string(&report) {
                    println!("{json}");
                }
            }
            Err(err) => {
                eprintln!("lyrel --shot failed: {err:#}");
                std::process::exit(1);
            }
        }
        return;
    }

    let open_path = open_path_from(args.into_iter());
    if forward_open_path(open_path.as_deref()) {
        return;
    }

    // After the forward: a launch that only hands a path to the running
    // window has no use for the PATH, and running the user's rc costs time.
    #[cfg(unix)]
    enrich_path_from_login_shell();

    // A package the user asked to have applied at the next launch. Deliberately
    // here: after the forward above, so a second launch that is really a
    // request to an existing window never replaces the bundle out from under
    // it, and before everything below, so there is no daemon to strand and no
    // window to flash. On success the updater takes over and this process is
    // done; on failure it has already discarded the plan and we start normally.
    if crate::core::update::apply_pending_at_launch() {
        return;
    }
    // If this launch *is* the relaunch an updater just performed, its outcome
    // file is waiting; fold it into the update state before the first window
    // reads it. Also covers the recovery relaunch after a failed install.
    crate::core::update::absorb_update_outcome_at_launch();

    let (config, config_outcome) = lyrel_ui_base::config::Config::load_with_outcome();
    let gui_language = config.gui_language.clone();
    // macOS: `font_thicken` is not applied here — it is baked into the
    // platform wrapper when the Application is built below, before any text
    // is drawn; see `platform_application`.

    // After the PATH enrichment above, which is what makes the candidate scan
    // see the user's real PATH rather than the stub a Finder launch inherits —
    // and before the daemon below, which forks every pane and so must already
    // carry the CLI's directory in its environment.
    crate::core::cli_install::install(config.install_cli_on_path);

    // Give desktop toasts the lyrel icon and name instead of notify-rust's
    // PowerShell fallback. Best-effort; no-op off Windows.
    #[cfg(target_os = "windows")]
    lyrel_terminal::aumid::init();

    let restore_session = config.restore_session;
    let _ = restore_session;
    if open_path.is_none() && forward_open_path(None) {
        return;
    }

    // `Application`, not the in-loop `App`, owns the native delegate. Register
    // before `run` so macOS can deliver Finder and URL events from launch.
    let (external_open_tx, external_open_rx) = smol::channel::unbounded();
    let application = platform_application(config.font_thicken)
        .with_assets(Assets)
        // The window-close path decides whether this process survives: with
        // the tray icon on, closing the last window retires to the tray, and
        // without it the close handler quits explicitly. The platform default
        // would quit on the last window unconditionally, which is exactly the
        // orphaned-daemon trap the tray is meant to prevent.
        .with_quit_mode(QuitMode::Explicit);
    application.on_open_urls(move |urls| {
        let _ = external_open_tx.try_send(urls);
    });
    // macOS relaunching an app that is already running — the Dock icon, a
    // double-click on the bundle, `open -a lyrel` — only reaches this process
    // as `applicationShouldHandleReopen:`, and gpui's delegate does nothing
    // with it unless a handler is registered. That is the one entrance a
    // tray-resident lyrel has: with `show_tray_icon` on, closing the last
    // window keeps the process and its Dock icon alive with nothing on
    // screen, and without this the icon's click was a no-op (the only ways
    // back in were ⌘N, the tray's "Show lyrel", or quitting and relaunching).
    // Like `on_open_urls`, the hook lives on `Application`, so it cannot go
    // beside the other app-level handlers in `keymap::init`; and like that
    // path it defers to the loop rather than opening windows on AppKit's
    // delegate stack, which is also how Zed's own reopen handler runs.
    application.on_reopen(|cx| {
        cx.spawn(async move |cx| {
            cx.update(crate::ui::windows::reopen);
        })
        .detach();
    });
    application.run(move |cx| {
        // gpui invokes this callback without an `App` context. Bridge it
        // back onto the application loop instead of touching UI state on
        // AppKit's delegate call stack.
        cx.spawn(async move |cx| {
            while let Ok(urls) = external_open_rx.recv().await {
                cx.update(|cx| handle_external_opens(urls, cx));
            }
        })
        .detach();
        gpui_kit::init(cx);
        crate::ui::ime::install(cx);
        lyrel_workbench_editor::init(cx);
        lyrel_workbench_editor::highlighter::warmup_syntect_bundle();
        // Markdown previews resolve their proxy with the same desktop
        // precedence as the updater and installer; the workbench editor
        // links no installer machinery, so the resolver is injected here.
        crate::ui::app::LyrelApp::ensure_image_proxy_resolver(cx);
        register_bundled_fonts(cx);
        cx.activate(true);
        #[cfg(target_os = "macos")]
        set_dock_icon_for_bare_binary();
        lyrel_ui_base::i18n::set_locale(&gui_language);
        crate::core::explorer_context_menu::refresh_labels();
        // The load above is reused rather than re-read: reading the same
        // file twice at launch would report the same failure twice.
        cx.set_global(config);
        crate::ui::shell_layout::ShellLayoutRuntime::install(cx, safe_mode);
        crate::ui::window_plugins::WindowPluginRuntime::install(cx);
        cx.set_global(crate::ui::browser::HtmlPreviewService::default());
        crate::ui::caffeine::CaffeineState::init(cx);
        let show_tray = cx.global::<lyrel_ui_base::config::Config>().show_tray_icon;
        crate::ui::tray::TrayState::init(cx, show_tray);
        crate::ui::system_badge::SystemBadgeState::init(cx);
        cx.on_app_quit(|cx| {
            if cx.has_global::<crate::ui::tray::TrayState>() {
                cx.update_global::<crate::ui::tray::TrayState, _>(|tray, _| tray.shutdown());
            }
            async {}
        })
        .detach();
        lyrel_ui_base::host_registry::HostRegistry::insert(cx, lyrel_host::local::shared());
        crate::ui::motion::apply(cx);
        crate::ui::theme::refresh_system_appearance(cx);
        lyrel_ui_base::session::WorkspaceStore::init(cx);
        lyrel_ui_base::notification_history::ensure(cx);
        crate::ui::notification_history::install_source_resolver(cx);
        crate::ui::windows::WindowRegistry::init(cx);
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::theme::apply_cursor_hide_mode(cx);
        spawn_config_watcher(cx);
        spawn_next_app_events_listener(cx);
        crate::core::update::spawn_check(cx);
        crate::core::update::install_image_client(cx);
        #[cfg(target_os = "windows")]
        cx.background_executor()
            .spawn(smol::unblock(|| {
                if let Ok(exe) = std::env::current_exe()
                    && let Some(install_dir) = exe.parent()
                {
                    let _ = lyrel_foundation::next_helpers::reclaim_retired_dirs(
                        install_dir,
                        env!("CARGO_PKG_VERSION"),
                    );
                }
            }))
            .detach();
        keymap::init(cx);

        let reopen = crate::ui::windows::restore_target(cx, open_path.as_deref());
        crate::ui::windows::open_at(cx, reopen.map(|(id, _)| id), open_path);
        if crate::ui::windows::WindowRegistry::count(cx) > 0 {
            if let Some(path) = update_health_file {
                cx.background_executor()
                    .spawn(smol::unblock(move || {
                        lyrel_updater::report_launch_health(&path)
                    }))
                    .detach();
            }
        }
        crate::ui::windows::announce_detached_at_launch(cx, reopen);
        if config_outcome.failed() {
            notify_config_load_failed(cx, config_outcome, true);
        }
    });
}

// The #1119 coverage moved with the implementation: the `font_thicken` switch
// now lives in `ui::platform`'s text-system wrapper, whose tests assert both
// the dilation gate and that no `AppleFontSmoothing` write reaches AppKit.

/// The watcher tick, from a reloaded file to the keys the app dispatches on.
///
/// The one thing #548 is for — hand-editing config.json and having the new
/// chord fire without a restart — crosses a file watcher, a debounce and a
/// keymap rebuild, and used to be covered nowhere. Most tests drive
/// `apply_reloaded_config` directly; the isolated symlink acceptance also
/// starts the real platform watcher and waits for its debounced reload.
#[cfg(test)]
mod config_reload_tests {
    use super::{apply_reloaded_config, is_theme_file};
    use gpui_kit::{Action as _, App, KeyContext, Keystroke, TestAppContext};
    use lyrel_ui_base::actions::SplitRight;
    use lyrel_ui_base::config::{Config, LoadOutcome};

    /// What the live keymap — the one gpui dispatches against — does with
    /// `keys` typed in a terminal.
    fn dispatched(cx: &App, keys: &str) -> Vec<&'static str> {
        let typed = [Keystroke::parse_with_os(keys, cx.platform_info().os)
            .expect("the typed keystroke parses")];
        let context = [KeyContext::parse("Terminal").expect("the context parses")];
        cx.key_bindings()
            .borrow()
            .bindings_for_input(&typed, &context)
            .0
            .iter()
            .map(|b| b.action().name())
            .collect()
    }

    /// An app running on `config`, as far as the config watcher can tell:
    /// the globals its tick reads, and a keymap built from that config.
    fn running_on(cx: &mut App, config: Config) {
        let dir = std::env::temp_dir().join(format!("lyrel-reload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        lyrel_foundation::core::config::set_config_dir(dir);

        gpui_kit::init(cx);
        cx.set_global(config);
        crate::ui::windows::WindowRegistry::init(cx);
        lyrel_ui_base::presets::load_registry(cx);
        crate::ui::keymap::init(cx);
    }

    fn bound_to_split_right(config: &mut Config, key: &str) {
        config.keybindings.insert(
            "SplitRight".to_string(),
            lyrel_foundation::core::config::KeybindingOverride::Add(key.to_string()),
        );
    }

    #[gpui_kit::test]
    fn a_hand_edited_binding_fires_without_a_restart(cx: &mut TestAppContext) {
        cx.update(|cx| {
            running_on(cx, Config::default());
            assert!(
                dispatched(cx, "ctrl-alt-9").is_empty(),
                "nothing is on the chord before the edit"
            );

            let mut edited = Config::default();
            bound_to_split_right(&mut edited, "ctrl-alt-9");
            let mut announced = false;
            assert!(
                apply_reloaded_config(cx, (edited, LoadOutcome::Parsed), &mut announced),
                "a moved binding rebuilds the keymap"
            );

            assert_eq!(
                dispatched(cx, "ctrl-alt-9"),
                vec![SplitRight::name_for_type()],
                "the hand-edited chord reaches the keymap gpui dispatches on"
            );
        });
    }

    #[gpui_kit::test]
    fn a_save_that_moves_no_binding_leaves_the_keymap_alone(cx: &mut TestAppContext) {
        cx.update(|cx| {
            running_on(cx, Config::default());

            // The app's own `save()` fires this watcher on every sidebar drag.
            let mut unrelated = Config::default();
            unrelated.dim_inactive_panes = !unrelated.dim_inactive_panes;
            let mut announced = false;
            assert!(
                !apply_reloaded_config(
                    cx,
                    (unrelated.clone(), LoadOutcome::Parsed),
                    &mut announced
                ),
                "an unrelated save must not rebuild the keymap"
            );
            assert_eq!(
                cx.global::<Config>().dim_inactive_panes,
                unrelated.dim_inactive_panes,
                "the reload still took effect; only the rebind was skipped"
            );
        });
    }

    #[gpui_kit::test]
    fn a_broken_config_does_not_take_the_users_keys_away(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let mut user = Config::default();
            bound_to_split_right(&mut user, "ctrl-alt-9");
            running_on(cx, user);
            assert_eq!(
                dispatched(cx, "ctrl-alt-9"),
                vec![SplitRight::name_for_type()]
            );

            // A quarantined load hands back stand-in defaults, and the global
            // is deliberately left alone — so nothing may rebind off them.
            let mut announced = false;
            assert!(
                !apply_reloaded_config(
                    cx,
                    (Config::default(), LoadOutcome::Quarantined),
                    &mut announced
                ),
                "a load that failed has nothing to compare and must not rebind"
            );
            assert!(announced, "the breakage is announced");
            assert_eq!(
                cx.global::<Config>().keybindings.get("SplitRight"),
                Some(&lyrel_foundation::core::config::KeybindingOverride::Add(
                    "ctrl-alt-9".to_string()
                )),
                "the running config survives the broken file"
            );
            assert_eq!(
                dispatched(cx, "ctrl-alt-9"),
                vec![SplitRight::name_for_type()],
                "and so do the keys the app is dispatching on"
            );

            // The file parses again: the latch clears, so a second breakage
            // can speak up.
            let mut fixed = Config::default();
            bound_to_split_right(&mut fixed, "ctrl-alt-8");
            assert!(apply_reloaded_config(
                cx,
                (fixed, LoadOutcome::Parsed),
                &mut announced
            ));
            assert!(!announced);
            assert_eq!(
                dispatched(cx, "ctrl-alt-8"),
                vec![SplitRight::name_for_type()]
            );
            assert!(
                dispatched(cx, "ctrl-alt-9").is_empty(),
                "the chord the fixed file dropped is retired"
            );
        });
    }

    /// Run alone: the config directory override is process-wide and immutable.
    /// This deliberately uses the platform's real notify backend rather than
    /// calling the reload tick; Windows needs directory-symlink permission.
    #[gpui_kit::test]
    #[ignore = "real filesystem watcher and symlink; run this exact test in its own process"]
    fn symlinked_config_directory_reloads_live_bindings(cx: &mut TestAppContext) {
        use std::time::{Duration, Instant};

        // notify wakes the executor from a real OS thread, not the test scheduler.
        cx.executor().allow_parking();

        eprintln!(
            "native watcher backend: {}",
            std::any::type_name::<notify::RecommendedWatcher>()
        );

        let fixture = tempfile::tempdir().unwrap();
        let target = fixture.path().join("real");
        let linked = fixture.path().join("linked");
        std::fs::create_dir(&target).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir(&target, &linked)
            .expect("the acceptance runner must permit real directory symlinks");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &linked).unwrap();
        assert!(std::fs::symlink_metadata(&linked).unwrap().is_symlink());
        assert_eq!(
            std::fs::canonicalize(&linked).unwrap(),
            std::fs::canonicalize(&target).unwrap()
        );
        let original = r#"{"font_size":15,"keybindings":{"SplitRight":["ctrl-alt-9"]},"fixture_owned":"keep"}"#;
        std::fs::write(target.join("config.json"), original).unwrap();
        lyrel_foundation::core::config::set_config_dir(linked.clone());
        assert_eq!(
            lyrel_foundation::core::config::config_dir_path(),
            Some(linked.clone()),
            "run with --exact --ignored so no other test pins the config directory first"
        );
        cx.update(|cx| {
            running_on(cx, Config::load());
            assert_eq!(
                dispatched(cx, "ctrl-alt-9"),
                vec![SplitRight::name_for_type()]
            );
            assert!(dispatched(cx, "ctrl-alt-8").is_empty());
            super::spawn_config_watcher(cx);
        });
        cx.run_until_parked();

        let wait_for = |cx: &mut TestAppContext, ready: &dyn Fn(&App) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                cx.executor().advance_clock(Duration::from_millis(20));
                cx.run_until_parked();
                if cx.update(|cx| ready(cx)) {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "the real watcher never applied the edit"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        // An editor reached through the resolved target, not the watched alias.
        let edited = r#"{"font_size":23,"keybindings":{"SplitRight":["ctrl-alt-8"]},"fixture_owned":"keep"}"#;
        std::fs::write(target.join("config.json"), edited).unwrap();
        wait_for(cx, &|cx| {
            cx.global::<Config>().font_size == 23.0
                && dispatched(cx, "ctrl-alt-8") == vec![SplitRight::name_for_type()]
                && dispatched(cx, "ctrl-alt-9").is_empty()
        });
        assert_eq!(
            std::fs::read_to_string(target.join("config.json")).unwrap(),
            edited
        );

        // Editing through the alias works too, without replacing the live app.
        std::fs::write(linked.join("config.json"), original).unwrap();
        wait_for(cx, &|cx| {
            cx.global::<Config>().font_size == 15.0
                && dispatched(cx, "ctrl-alt-9") == vec![SplitRight::name_for_type()]
                && dispatched(cx, "ctrl-alt-8").is_empty()
        });
        assert_eq!(
            std::fs::read_to_string(target.join("config.json")).unwrap(),
            original
        );

        let mut profile = lyrel_foundation::core::ssh_profile::SshProfile::new("symlink-fixture");
        profile.host = "fixture.invalid".to_string();
        let servers = serde_json::to_string(&serde_json::json!({
            "ssh_profiles": [profile]
        }))
        .unwrap();
        std::fs::write(
            target.join(lyrel_foundation::core::config::SERVERS_FILE),
            &servers,
        )
        .unwrap();
        wait_for(cx, &|cx| {
            cx.global::<Config>()
                .ssh_profiles
                .iter()
                .any(|profile| profile.host == "fixture.invalid")
        });

        let themes = target.join("themes");
        std::fs::create_dir(&themes).unwrap();
        let mut theme = lyrel_ui_base::presets::builtins().remove(0);
        theme.name = "Symlink theme".to_string();
        std::fs::write(
            themes.join("symlink-fixture.yaml"),
            lyrel_ui_base::presets::to_yaml(&theme),
        )
        .unwrap();
        wait_for(cx, &|cx| {
            lyrel_ui_base::presets::all(cx)
                .iter()
                .any(|theme| theme.id == "symlink-fixture" && theme.name == "Symlink theme")
        });

        // A bad config cannot retire live bindings or stop theme reloads.
        let broken = "{ not valid JSON";
        std::fs::write(target.join("config.json"), broken).unwrap();
        theme.name = "Theme while config is broken".to_string();
        std::fs::write(
            themes.join("symlink-fixture.yaml"),
            lyrel_ui_base::presets::to_yaml(&theme),
        )
        .unwrap();
        wait_for(cx, &|cx| {
            lyrel_ui_base::presets::all(cx).iter().any(|theme| {
                theme.id == "symlink-fixture" && theme.name == "Theme while config is broken"
            })
        });
        cx.update(|cx| {
            assert_eq!(cx.global::<Config>().font_size, 15.0);
            assert_eq!(
                dispatched(cx, "ctrl-alt-9"),
                vec![SplitRight::name_for_type()]
            );
            assert_eq!(cx.global::<Config>().ssh_profiles.len(), 1);
        });
        assert_eq!(
            std::fs::read_to_string(target.join("config.json")).unwrap(),
            broken
        );
        assert_eq!(
            std::fs::read_to_string(target.join("config.json.corrupt")).unwrap(),
            broken
        );
        assert_eq!(
            std::fs::read_to_string(target.join(lyrel_foundation::core::config::SERVERS_FILE))
                .unwrap(),
            servers
        );

        std::fs::write(linked.join("config.json"), edited).unwrap();
        wait_for(cx, &|cx| {
            cx.global::<Config>().font_size == 23.0
                && dispatched(cx, "ctrl-alt-8") == vec![SplitRight::name_for_type()]
                && dispatched(cx, "ctrl-alt-9").is_empty()
        });
    }

    /// The watcher covers the whole config directory, and the themes half of
    /// it has to keep reloading even when config.json does not parse.
    #[test]
    fn only_theme_files_beside_the_config_count_as_themes() {
        use std::path::Path;
        assert!(is_theme_file(Path::new("/cfg/themes/solar.yaml")));
        assert!(is_theme_file(Path::new("/cfg/themes/solar.YML")));
        assert!(is_theme_file(Path::new("/cfg/themes/solar.itermcolors")));
        assert!(!is_theme_file(Path::new("/cfg/themes/notes.txt")));
        assert!(!is_theme_file(Path::new("/cfg/config.json")));
        assert!(!is_theme_file(Path::new("/cfg/solar.yaml")));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::{merge_paths, path_from_shell_output};

    #[test]
    fn path_from_shell_output_reads_between_the_markers() {
        // The shape `zsh -i` actually prints: an rc that greets the user, the
        // `can't change option: zle` chatter `-i` earns without a tty, and an
        // exit hook that prints after the PATH.
        assert_eq!(
            path_from_shell_output(
                b"hello\n(eval):1: can't change option: zle\n\
                  __LYREL_PATH__/opt/bin:/usr/bin__LYREL_PATH__bye\n"
            )
            .as_deref(),
            Some("/opt/bin:/usr/bin")
        );
        assert_eq!(
            path_from_shell_output(b"hello\n__LYREL_PATH__/opt/bin"),
            None
        );
        assert_eq!(path_from_shell_output(b"/opt/bin:/usr/bin\n"), None);
    }

    #[test]
    fn merge_paths_prefers_primary_dedupes_and_drops_empties() {
        assert_eq!(
            merge_paths("/opt/homebrew/bin:/usr/bin", "/usr/bin:/bin:"),
            "/opt/homebrew/bin:/usr/bin:/bin"
        );
        assert_eq!(
            merge_paths(
                "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin",
                "/usr/bin:/bin"
            ),
            "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
        );
        assert_eq!(merge_paths("", "/usr/bin"), "/usr/bin");
    }
}

#[cfg(test)]
mod argument_tests {
    use super::{
        config_dir_from, explorer_menu_action_from, forward_open_path_with, open_path_from,
        parse_browser_open_args,
    };
    use std::ffi::OsString;
    use std::path::PathBuf;

    /// The installer passes exactly one of these; every other launch — above
    /// all a plain `--open-path` from the very menu they register — must fall
    /// through to normal startup instead of rewriting the registry and exiting.
    #[test]
    fn explorer_menu_flags_are_distinguished_and_otherwise_absent() {
        assert_eq!(
            explorer_menu_action_from(&[OsString::from("--register-explorer-menu")]),
            Some(true)
        );
        assert_eq!(
            explorer_menu_action_from(&[OsString::from("--unregister-explorer-menu")]),
            Some(false)
        );
        assert_eq!(
            explorer_menu_action_from(&[OsString::from("--open-path"), OsString::from("/work")]),
            None
        );
        assert_eq!(explorer_menu_action_from(&[]), None);
    }

    #[test]
    fn open_path_accepts_separate_and_equals_forms() {
        let separate = open_path_from(
            ["--config-dir", "/cfg", "--open-path", "/work"]
                .into_iter()
                .map(OsString::from),
        );
        assert_eq!(separate, Some(PathBuf::from("/work")));

        let equals = open_path_from([OsString::from("--open-path=C:\\work")].into_iter());
        assert_eq!(equals, Some(PathBuf::from("C:\\work")));
    }

    #[test]
    fn config_dir_accepts_native_separate_and_equals_forms() {
        let separate = config_dir_from(
            [OsString::from("--config-dir"), OsString::from("C:\\cfg")].into_iter(),
        );
        assert_eq!(separate, Some(PathBuf::from("C:\\cfg")));

        let equals = config_dir_from([OsString::from("--config-dir=C:\\cfg")].into_iter());
        assert_eq!(equals, Some(PathBuf::from("C:\\cfg")));
    }

    #[test]
    fn safe_mode_flag_detected_before_loading_user_config() {
        assert!(super::safe_mode_from(
            ["--config-dir", "/cfg", "--safe-mode"]
                .into_iter()
                .map(OsString::from),
        ));
        assert!(!super::safe_mode_from(
            ["--config-dir", "/cfg", "--open-path", "/work"]
                .into_iter()
                .map(OsString::from),
        ));
        assert!(!super::safe_mode_from(std::iter::empty()));
    }

    #[cfg(windows)]
    #[test]
    fn open_path_preserves_unpaired_utf16_from_windows_arguments() {
        use std::os::windows::ffi::OsStringExt as _;

        let native_path =
            OsString::from_wide(&[b'C' as u16, b':' as u16, b'\\' as u16, 0xD800, b'x' as u16]);
        let parsed =
            open_path_from([OsString::from("--open-path"), native_path.clone()].into_iter());
        assert_eq!(parsed, Some(PathBuf::from(native_path.clone())));

        let mut equals_arg = OsString::from("--open-path=");
        equals_arg.push(&native_path);
        assert_eq!(
            open_path_from([equals_arg].into_iter()),
            Some(PathBuf::from(native_path))
        );
    }

    #[test]
    fn a_pathless_forward_asks_the_gui_to_surface_and_exits_only_on_bool_true() {
        let delivered = forward_open_path_with(
            None,
            || false,
            |actual| {
                assert_eq!(actual, None, "a pathless request carries no wire path");
                Ok(true)
            },
        );
        assert!(delivered, "a GUI accepted the surface request");

        assert!(!forward_open_path_with(None, || false, |_| Ok(false)));
        assert!(!forward_open_path_with(
            None,
            || false,
            |_| { Err(anyhow::anyhow!("runtime is not running")) }
        ));
    }

    #[test]
    fn early_dispatch_is_skipped_when_the_recorded_daemon_is_dead() {
        assert!(!forward_open_path_with(
            None,
            || true,
            |_| -> anyhow::Result<bool> {
                panic!("the probe must not dispatch when the runtime is absent")
            },
        ));
        assert!(!forward_open_path_with(
            Some(std::path::Path::new("/work")),
            || true,
            |_| -> anyhow::Result<bool> {
                panic!("the probe must not dispatch when the runtime is absent")
            },
        ));
    }

    #[test]
    fn early_dispatch_exits_only_after_a_gui_accepts_the_path() {
        let path = std::env::current_dir().unwrap().join("folder with spaces");
        let expected = path.to_str().unwrap().to_owned();
        let delivered = forward_open_path_with(
            Some(&path),
            || false,
            |actual| {
                assert_eq!(actual, Some(expected));
                Ok(true)
            },
        );

        assert!(delivered);
        assert!(!forward_open_path_with(
            Some(&path),
            || false,
            |_| Ok(false)
        ));
        assert!(!forward_open_path_with(
            Some(&path),
            || false,
            |_| { Err(anyhow::anyhow!("runtime is not running")) }
        ));
    }

    #[test]
    fn early_dispatch_resolves_relative_paths_before_cross_process_delivery() {
        let relative = std::path::Path::new("workspace");
        let expected = std::env::current_dir()
            .unwrap()
            .join(relative)
            .to_str()
            .unwrap()
            .to_owned();

        assert!(forward_open_path_with(
            Some(relative),
            || false,
            |actual| {
                assert_eq!(actual, Some(expected));
                Ok(true)
            }
        ));
    }

    #[test]
    fn browser_open_parser_normalizes_loopback_and_rejects_non_http_urls() {
        let ws = uuid::Uuid::new_v4();
        let parsed = parse_browser_open_args(&[
            "http://127.0.0.1:3000/callback".into(),
            "--workspace".into(),
            ws.to_string(),
            "--json".into(),
        ])
        .unwrap();
        assert_eq!(parsed.url, "http://127.0.0.1:3000/callback");
        assert_eq!(parsed.workspace, Some(ws));
        assert!(parsed.json);

        assert!(parse_browser_open_args(&["javascript:alert(1)".into()]).is_err());
        assert!(parse_browser_open_args(&[]).is_err());
    }

    #[test]
    fn agent_hook_maps_lifecycle_states_and_returns_antigravity_passive_response() {
        use lyrel_wire::agent::BlockActivityState;
        assert_eq!(
            super::map_hook_event_to_lifecycle("stop"),
            (BlockActivityState::Done, true)
        );
        assert_eq!(
            super::map_hook_event_to_lifecycle("permission-request"),
            (BlockActivityState::Blocked, false)
        );
        assert_eq!(
            super::map_hook_event_to_lifecycle("session-end"),
            (BlockActivityState::Exited, false)
        );
        assert_eq!(
            super::map_hook_event_to_lifecycle("tool-start"),
            (BlockActivityState::Working, false)
        );
        let reply = super::run_next_agent_hook_with(
            "antigravity",
            "post_agent_response",
            r#"{"hookEventName":"post_agent_response","message":"done"}"#,
            None,
            None,
        );
        assert!(
            reply.is_some(),
            "antigravity hook must return passive stdout reply"
        );
    }

    #[cfg(unix)]
    #[test]
    fn early_dispatch_keeps_non_utf8_paths_in_the_current_process() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;

        let path = std::env::temp_dir().join(OsString::from_vec(b"lyrel-\xff".to_vec()));
        let delivered = forward_open_path_with(
            Some(&path),
            || false,
            |_| panic!("a non-UTF-8 path must never be changed and sent over the string protocol"),
        );

        assert!(!delivered);
    }
}
