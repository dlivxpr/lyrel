use crate::ui::theme_transition;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Background, FontFeatures, Hsla, Menu, MenuItem, OsAction, SystemMenuType, Window,
    WindowBackgroundAppearance, linear_color_stop, linear_gradient, rgb,
};

use crate::ui::keymap::{
    ClearScrollback, CopyText, CutText, PasteText, RedoEdit, SelectAll, UndoEdit,
};
use lyrel_foundation::core::config::WindowBackdrop;
use lyrel_ui_base::actions::*;
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};
use lyrel_ui_base::presets::{self, Fill};
#[cfg(target_os = "windows")]
use std::sync::OnceLock;

pub(crate) fn set_menus(cx: &mut App) {
    cx.set_menus([
        Menu::new("lyrel").items([
            MenuItem::action(t(L10nKey::AppMenuAbout), About),
            MenuItem::action(t(L10nKey::AppMenuCheckForUpdates), CheckForUpdates),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuSettings), OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu(t(L10nKey::AppMenuServices), SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuHideApp), HideApp),
            MenuItem::action(t(L10nKey::AppMenuHideOthers), HideOthers),
            MenuItem::action(t(L10nKey::AppMenuShowAll), ShowAll),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuQuit), Quit),
        ]),
        Menu::new(t(L10nKey::AppMenuFile)).items([
            MenuItem::action(t(L10nKey::AppMenuNewTab), NewTab),
            MenuItem::action(t(L10nKey::AppMenuNewWorkspace), NewWorkspace),
            MenuItem::action(t(L10nKey::AppMenuNewWorktreeTab), NewWorktreeTab),
            MenuItem::separator(),
            // SSH is one of the reasons to pick lyrel and it had no entry in the
            // menu bar at all — the only routes were ⌘P and Settings, both of
            // which you have to already know about. Same labels as the palette,
            // so there is still one name per thing.
            MenuItem::action(t(L10nKey::CmdSshManageProfiles), OpenSshProfiles),
            MenuItem::action(t(L10nKey::CmdSshReconnect), RestartSshSession),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuSplitRight), SplitRight),
            MenuItem::action(t(L10nKey::AppMenuSplitDown), SplitDown),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuRenameTab), RenameTab),
            MenuItem::action(
                t(L10nKey::AppMenuCopyWorkingDirectory),
                CopyWorkingDirectory,
            ),
            MenuItem::action(t(L10nKey::CmdGoToDirectory), GoToDirectory),
            MenuItem::action(t(L10nKey::CmdInsertPathOrFile), InsertPathOrFile),
            MenuItem::action(t(L10nKey::AppMenuCopySessionId), CopyAgentSessionId),
            MenuItem::action(t(L10nKey::AppMenuForkSession), ForkAgentSession),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuClosePaneTab), CloseActiveTab),
            MenuItem::action(t(L10nKey::AppMenuCloseOtherTabs), CloseOtherTabs),
            MenuItem::action(t(L10nKey::AppMenuCloseTabsRight), CloseTabsToTheRight),
            MenuItem::action(t(L10nKey::AppMenuReopenClosedTab), ReopenClosedTab),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuRenameWorkspace), RenameWorkspace),
            MenuItem::action(t(L10nKey::AppMenuStopWorkspace), StopWorkspace),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuDeleteWorkspace), DeleteWorkspace),
        ]),
        Menu::new(t(L10nKey::AppMenuEdit)).items([
            MenuItem::os_action(t(L10nKey::AppMenuUndo), UndoEdit, OsAction::Undo),
            MenuItem::os_action(t(L10nKey::AppMenuRedo), RedoEdit, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(t(L10nKey::AppMenuCut), CutText, OsAction::Cut),
            MenuItem::os_action(t(L10nKey::AppMenuCopy), CopyText, OsAction::Copy),
            MenuItem::os_action(t(L10nKey::AppMenuPaste), PasteText, OsAction::Paste),
            MenuItem::os_action(t(L10nKey::AppMenuSelectAll), SelectAll, OsAction::SelectAll),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuFind), FindInTerminal),
            MenuItem::action(t(L10nKey::AppMenuFindNext), FindNext),
            MenuItem::action(t(L10nKey::AppMenuFindPrevious), FindPrevious),
        ]),
        Menu::new(t(L10nKey::AppMenuView)).items([
            MenuItem::action(t(L10nKey::AppMenuSearchEverywhere), TogglePalette),
            MenuItem::action(t(L10nKey::CmdGoToFile), QuickOpenFile),
            MenuItem::action(t(L10nKey::EditorGoToSymbolAction), EditorGoToSymbol),
            MenuItem::action(t(L10nKey::EditorNavigateBack), EditorNavigateBack),
            MenuItem::action(t(L10nKey::EditorNavigateForward), EditorNavigateForward),
            MenuItem::action(t(L10nKey::EditorSplitRight), EditorSplitRight),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuIncreaseFontSize), IncreaseFontSize),
            MenuItem::action(t(L10nKey::AppMenuDecreaseFontSize), DecreaseFontSize),
            MenuItem::action(t(L10nKey::AppMenuResetFontSize), ResetFontSize),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuLeftSidebar), ToggleLeftPanel),
            MenuItem::action(t(L10nKey::AppMenuRightPanel), ToggleRightPanel),
            MenuItem::action(t(L10nKey::AppMenuCodePanel), ToggleCodePanel),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::CmdSshRemoteFiles), ToggleSftp),
            MenuItem::action(t(L10nKey::CmdSshPortForwarding), ShowSshForwards),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuFocusNextPane), FocusNextPane),
            MenuItem::action(t(L10nKey::AppMenuFocusPreviousPane), FocusPrevPane),
            MenuItem::action(t(L10nKey::CmdNavigateFocusBack), NavigateFocusBack),
            MenuItem::action(t(L10nKey::CmdNavigateFocusForward), NavigateFocusForward),
            // No "Zoom Pane" here. It is bound to ⇧⌘↵, and gpui's macOS menu
            // builder has no key equivalent for `enter`: it hands AppKit the
            // literal string "enter", which takes the "e" — so the item drew
            // itself as ⇧⌘E, which is Code Panel's chord, and pressing it
            // opened the code panel. A menu item that teaches the wrong key and
            // points at another command is worse than no menu item. Zoom Pane
            // keeps its place in ⌘P, in a pane's own menu (drawn by us, with
            // the right chord), and on the Keybindings page.
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuClearScrollback), ClearScrollback),
            // No "Enter Full Screen" here: AppKit puts its own at the bottom of
            // any menu named View, so ours sat directly above it — the same
            // command twice, under two different shortcuts. ⌘↵ still works and
            // is listed on the Keybindings page.
        ]),
        Menu::new(t(L10nKey::AppMenuWindow)).items(window_menu_items(cx)),
        Menu::new(t(L10nKey::AppMenuHelp)).items([
            MenuItem::action(t(L10nKey::AppMenuDocumentation), OpenDocumentation),
            MenuItem::action(t(L10nKey::AppMenuKeyboardShortcuts), ShowKeyboardShortcuts),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuProjectPage), OpenProject),
            MenuItem::action(t(L10nKey::AppMenuReportIssue), ReportIssue),
            MenuItem::separator(),
            MenuItem::action(t(L10nKey::AppMenuRestartServer), RestartDaemon),
        ]),
    ]);
    #[cfg(target_os = "macos")]
    fix_native_menu_key_equivalents();
}

/// The key equivalent a native menu item should carry instead of `key`, or
/// `None` when gpui already mapped it (or it is a plain character). gpui
/// 0.3.9's `key_to_native` no longer maps `"enter"`/`"tab"` — that mapping
/// was a fork patch — so an item bound to one of those keys would keep the
/// literal word as its keyEquivalent: AppKit renders and matches its first
/// character (⌘E for "enter", ⌘T for "tab"), which is a wrong glyph that can
/// shadow another command's chord. The rewrite uses only the official
/// NSMenuItem API and never touches the binding itself — the keystroke in
/// the keymap stays `secondary-enter`/`shift-tab`, only the menu's native
/// equivalent string is corrected to the control character it means.
///
/// Pure function so the table is unit-testable on every platform.
#[cfg(target_os = "macos")]
fn native_menu_key_equivalent_fix(key: &str) -> Option<&'static str> {
    match key {
        "enter" => Some("\r"),
        "tab" => Some("\t"),
        _ => None,
    }
}

/// Walks the just-installed main menu and repairs enter/tab key equivalents
/// in place. Runs after every `set_menus`: the menu bar is rebuilt on theme,
/// locale and workspace-roster changes, and each rebuild reintroduces the
/// unmapped strings.
#[cfg(target_os = "macos")]
fn fix_native_menu_key_equivalents() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSMenu};
    use objc2_foundation::NSString;

    fn walk(menu: &NSMenu) {
        for item in menu.itemArray().iter() {
            if let Some(submenu) = item.submenu() {
                walk(&submenu);
            }
            if let Some(fixed) = native_menu_key_equivalent_fix(&item.keyEquivalent().to_string()) {
                item.setKeyEquivalent(&NSString::from_str(fixed));
            }
        }
    }

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    if let Some(menu) = app.mainMenu() {
        walk(&menu);
    }
}

fn window_menu_items(cx: &App) -> Vec<MenuItem> {
    let order = crate::ui::windows::menu_order(cx);
    let store = lyrel_ui_base::session::WorkspaceStore::all(cx);

    let slot_action = |index: usize| -> Option<Box<dyn gpui_kit::Action>> {
        Some(match index {
            0 => Box::new(SelectWorkspace1),
            1 => Box::new(SelectWorkspace2),
            2 => Box::new(SelectWorkspace3),
            3 => Box::new(SelectWorkspace4),
            4 => Box::new(SelectWorkspace5),
            5 => Box::new(SelectWorkspace6),
            6 => Box::new(SelectWorkspace7),
            7 => Box::new(SelectWorkspace8),
            8 => Box::new(SelectWorkspace9),
            _ => return None,
        })
    };

    let mut items = vec![
        MenuItem::action(t(L10nKey::AppMenuMinimize), MinimizeWindow),
        MenuItem::action(t(L10nKey::AppMenuZoom), ZoomWindow),
        MenuItem::separator(),
    ];
    let workspace_start = items.len();
    // Slot order, open and closed interleaved: the item's position is its
    // number and its shortcut, so it cannot move when a window closes (#760).
    // A closed one says so with its age instead.
    for (i, (id, open)) in order.iter().enumerate() {
        if store.get(*id).is_none() {
            continue;
        }
        let Some(action) = slot_action(i) else { break };
        let name = t(L10nKey::WindowUntitled).to_string();
        let label = if *open {
            name
        } else {
            format!("{name} (closed)")
        };
        items.push(MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: false,
            disabled: false,
        });
    }
    if items.len() == workspace_start {
        items.push(MenuItem::action(
            t(L10nKey::AppMenuNewWorkspace),
            NewWorkspace,
        ));
    }
    items
}

/// Default background alpha used while a backdrop material is active and
/// neither the theme nor the config overrides the opacity — a fully opaque
/// fill would hide the material behind it.
pub(crate) const SYSTEM_MATERIAL_OPACITY: f32 = 0.82;

/// What a window's background resolves to, including the material the
/// published gpui 0.3.9 no longer names: `AcrylicBackdrop` (the fork's
/// variant, `DWMSBT_TRANSIENTWINDOW`, never shipped). The app owns this state
/// and drives the native attributes for it itself — see `ui::backdrop` — so
/// the Acrylic setting and its build fallback survive the migration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BackdropAppearance {
    #[cfg(target_os = "windows")]
    Opaque,
    Transparent,
    Blurred,
    #[cfg(target_os = "windows")]
    MicaBackdrop,
    #[cfg(target_os = "windows")]
    MicaAltBackdrop,
    #[cfg(target_os = "windows")]
    AcrylicBackdrop,
}

impl BackdropAppearance {
    /// What gpui is told. Every variant but Acrylic maps onto the same-named
    /// public variant; Acrylic rides on `Transparent` — a transparent frame
    /// buffer with grayscale text — while `ui::backdrop` selects
    /// `DWMSBT_TRANSIENTWINDOW` itself. The published Windows backend treats
    /// every non-`Opaque` appearance identically for clearing and subpixel
    /// rendering, so the carrier is behaviourally neutral.
    pub(crate) fn as_gpui(self) -> WindowBackgroundAppearance {
        match self {
            #[cfg(target_os = "windows")]
            Self::Opaque => WindowBackgroundAppearance::Opaque,
            Self::Transparent => WindowBackgroundAppearance::Transparent,
            Self::Blurred => WindowBackgroundAppearance::Blurred,
            #[cfg(target_os = "windows")]
            Self::MicaBackdrop => WindowBackgroundAppearance::MicaBackdrop,
            #[cfg(target_os = "windows")]
            Self::MicaAltBackdrop => WindowBackgroundAppearance::MicaAltBackdrop,
            #[cfg(target_os = "windows")]
            Self::AcrylicBackdrop => WindowBackgroundAppearance::Transparent,
        }
    }

    /// Whether the window content sits over a blur/mica/acrylic layer instead
    /// of plain transparency — the set `material_active` used to match on the
    /// gpui enum, Acrylic included.
    pub(crate) fn is_material(self) -> bool {
        #[cfg(target_os = "windows")]
        {
            matches!(
                self,
                Self::Blurred | Self::MicaBackdrop | Self::MicaAltBackdrop | Self::AcrylicBackdrop
            )
        }
        #[cfg(not(target_os = "windows"))]
        {
            matches!(self, Self::Blurred)
        }
    }
}

/// What the app's native sync must do to the WCA accent (`WCA_ACCENT_POLICY`)
/// after `gpui`'s `set_background_appearance` has run.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WcaPolicy {
    /// Leave whatever `gpui` just wrote (`Opaque`/`Transparent`, or pre-22H2 `Blurred`).
    Keep,
    /// Disable the WCA accent (`ACCENT_DISABLED`) so DWM honors `DWMWA_SYSTEMBACKDROP_TYPE`.
    Disable,
    /// Enable classic WCA acrylic (`ACCENT_ENABLE_ACRYLICBLURBEHIND`). `gpui-fast` 0.1.16
    /// switched `Blurred` on Windows 11 22H2+ to disable WCA and set `DWMSBT_TRANSIENTWINDOW`,
    /// which would collapse `Blur` onto `Acrylic` and lose real-time blur on unfocused windows.
    EnableAcrylic,
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MaterialPlan {
    /// How `WCA_ACCENT_POLICY` should be adjusted after `gpui` runs.
    pub(crate) wca: WcaPolicy,
    /// Value to write to `DWMWA_SYSTEMBACKDROP_TYPE`: the material to select,
    /// or `DWMSBT_NONE` to clear one set earlier. `None` below build 22621,
    /// where the attribute does not exist.
    pub(crate) dwmsbt: Option<u32>,
    /// Nudge the non-client frame (`SWP_FRAMECHANGED`) so DWM re-renders the
    /// backdrop immediately — what the fork's backend did on every DWM write
    /// and the published one omits, leaving a runtime switch invisible until
    /// the next resize.
    pub(crate) refresh_frame: bool,
}

#[cfg(target_os = "windows")]
impl MaterialPlan {
    pub(crate) const NOOP: Self = Self {
        wca: WcaPolicy::Keep,
        dwmsbt: None,
        refresh_frame: false,
    };
}

/// `DWM_SYSTEMBACKDROP_TYPE` values (dwmapi.h): off, Mica, Acrylic, Mica Alt.
#[cfg(target_os = "windows")]
pub(crate) const DWMSBT_NONE: u32 = 1;
#[cfg(target_os = "windows")]
pub(crate) const DWMSBT_MAINWINDOW: u32 = 2;
#[cfg(target_os = "windows")]
pub(crate) const DWMSBT_TRANSIENTWINDOW: u32 = 3;
#[cfg(target_os = "windows")]
pub(crate) const DWMSBT_TABBEDWINDOW: u32 = 4;

#[cfg(target_os = "windows")]
pub(crate) fn material_plan(target: BackdropAppearance, build: u32) -> MaterialPlan {
    use BackdropAppearance::*;
    if build < 22_621 {
        return MaterialPlan::NOOP;
    }
    match target {
        MicaBackdrop | MicaAltBackdrop | AcrylicBackdrop => MaterialPlan {
            wca: WcaPolicy::Disable,
            dwmsbt: Some(match target {
                MicaBackdrop => DWMSBT_MAINWINDOW,
                MicaAltBackdrop => DWMSBT_TABBEDWINDOW,
                _ => DWMSBT_TRANSIENTWINDOW,
            }),
            refresh_frame: true,
        },
        Blurred => MaterialPlan {
            wca: WcaPolicy::EnableAcrylic,
            dwmsbt: Some(DWMSBT_NONE),
            refresh_frame: true,
        },
        Opaque | Transparent => MaterialPlan {
            wca: WcaPolicy::Keep,
            dwmsbt: Some(DWMSBT_NONE),
            refresh_frame: true,
        },
    }
}

/// Maps the requested backdrop to the window appearance, falling back
/// down the chain when the OS build predates a material: Mica needs Windows
/// 11 22H2 (build 22621), acrylic needs 1809 (build 17763); below that plain
/// translucency is the best Windows can do.
#[cfg(target_os = "windows")]
pub(crate) fn windows_background_appearance(
    backdrop: WindowBackdrop,
    blur: bool,
    build: u32,
) -> BackdropAppearance {
    match backdrop {
        WindowBackdrop::Auto => {
            if blur {
                BackdropAppearance::Blurred
            } else {
                BackdropAppearance::Transparent
            }
        }
        WindowBackdrop::Blur => {
            if build >= 17_763 {
                BackdropAppearance::Blurred
            } else {
                BackdropAppearance::Transparent
            }
        }
        WindowBackdrop::Mica => {
            if build >= 22_621 {
                BackdropAppearance::MicaBackdrop
            } else if build >= 17_763 {
                BackdropAppearance::Blurred
            } else {
                BackdropAppearance::Transparent
            }
        }
        WindowBackdrop::MicaAlt => {
            if build >= 22_621 {
                BackdropAppearance::MicaAltBackdrop
            } else if build >= 17_763 {
                BackdropAppearance::Blurred
            } else {
                BackdropAppearance::Transparent
            }
        }
        WindowBackdrop::Acrylic => {
            if build >= 22_621 {
                BackdropAppearance::AcrylicBackdrop
            } else if build >= 17_763 {
                BackdropAppearance::Blurred
            } else {
                BackdropAppearance::Transparent
            }
        }
        WindowBackdrop::Off => BackdropAppearance::Transparent,
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_build_number() -> u32 {
    static BUILD: OnceLock<u32> = OnceLock::new();
    *BUILD.get_or_init(|| {
        use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
        use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
        let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
        // RtlGetVersion is not subject to the app-compat version lying that
        // GetVersionEx is, and unlike GetVersionEx it does not require
        // dwOSVersionInfoSize to be pre-filled; set it anyway so the call
        // matches the documented contract.
        info.dwOSVersionInfoSize = std::mem::size_of_val(&info) as u32;
        let status = unsafe { RtlGetVersion(&mut info) };
        if status == 0 {
            info.dwBuildNumber
        } else {
            // Unknown build: treat it as too old, so the fallback chain picks
            // the most conservative material instead of a silent no-op.
            0
        }
    })
}

pub(crate) fn resolved_background_appearance(
    backdrop: WindowBackdrop,
    blur: bool,
) -> BackdropAppearance {
    #[cfg(target_os = "windows")]
    {
        windows_background_appearance(backdrop, blur, windows_build_number())
    }
    #[cfg(not(target_os = "windows"))]
    {
        // `window_backdrop` is a Windows-only setting and this platform has
        // no UI to change or clear it (only "Reset window overrides", which
        // also clobbers opacity). If any variant pinned the appearance
        // here, the local blur switch would silently show a checked state
        // that isn't rendered — so every variant, including Off and Blur,
        // defers to the legacy toggle. (A Windows-synced "off" therefore
        // does not force transparency on macOS/Linux; the local blur switch
        // stays authoritative.)
        let _ = backdrop;
        if blur {
            BackdropAppearance::Blurred
        } else {
            BackdropAppearance::Transparent
        }
    }
}

/// Whether the resolved backdrop on this platform is actually a material —
/// i.e. the window content sits over a blur/mica layer instead of plain
/// transparency. Derived from `resolved_background_appearance` so the
/// opacity defaulting and the appearance resolution can never disagree: on
/// very old builds `Blur`/`Acrylic` fall back to `Transparent`, and a
/// see-through window with no material behind it gets no special opacity.
///
/// `Auto` never counts, even when the legacy blur toggle resolves it to
/// `Blurred`. It is the default for every config written before this
/// setting existed, and those windows were opaque with opaque sidebars —
/// treating them as materials would silently turn an untouched install
/// see-through on first launch after an update. Only an explicit pick in
/// the backdrop dropdown opts a window into the translucent defaults.
pub(crate) fn material_active(backdrop: WindowBackdrop, blur: bool) -> bool {
    cfg!(target_os = "windows")
        && backdrop != WindowBackdrop::Auto
        && resolved_background_appearance(backdrop, blur).is_material()
}

/// The window's background alpha when neither the config nor the theme sets
/// an explicit opacity: translucent enough to show an active material,
/// fully opaque otherwise. Single source of truth for `apply_theme` and the
/// settings slider, so the two can never drift apart.
pub(crate) fn default_window_opacity(backdrop: WindowBackdrop, blur: bool) -> f32 {
    if material_active(backdrop, blur) {
        SYSTEM_MATERIAL_OPACITY
    } else {
        1.0
    }
}

/// The window's background alpha: the config override, else the theme's,
/// else the backdrop's default.
fn effective_window_opacity(config: &Config, theme: &presets::Theme, blur: bool) -> f32 {
    config
        .window_opacity
        .or(theme.opacity)
        .unwrap_or_else(|| default_window_opacity(config.window_backdrop, blur))
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_window_appearance(
    resolved: BackdropAppearance,
    opacity: f32,
) -> BackdropAppearance {
    match resolved {
        BackdropAppearance::Transparent | BackdropAppearance::Blurred if opacity >= 1.0 => {
            BackdropAppearance::Opaque
        }
        other => other,
    }
}

fn window_appearance(backdrop: WindowBackdrop, blur: bool, opacity: f32) -> BackdropAppearance {
    let resolved = resolved_background_appearance(backdrop, blur);
    #[cfg(target_os = "windows")]
    {
        windows_window_appearance(resolved, opacity)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = opacity;
        resolved
    }
}

#[derive(Default)]
struct AppliedAppearance(std::collections::HashMap<gpui_kit::WindowId, BackdropAppearance>);

impl gpui_kit::Global for AppliedAppearance {}

fn record_applied_appearance(
    window: &Window,
    appearance: BackdropAppearance,
    cx: &mut App,
) -> Option<BackdropAppearance> {
    let id = window.window_handle().window_id();
    let live: std::collections::HashSet<gpui_kit::WindowId> =
        cx.windows().iter().map(|w| w.window_id()).collect();
    let applied = cx.default_global::<AppliedAppearance>();
    applied.0.retain(|known, _| live.contains(known));
    applied.0.insert(id, appearance)
}

fn take_appearance_change(window: &Window, appearance: BackdropAppearance, cx: &mut App) -> bool {
    let id = window.window_handle().window_id();
    if cx
        .try_global::<AppliedAppearance>()
        .and_then(|applied| applied.0.get(&id).copied())
        == Some(appearance)
    {
        return false;
    }
    record_applied_appearance(window, appearance, cx) != Some(appearance)
}

pub(crate) fn tabular_figures() -> FontFeatures {
    FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
}

pub(crate) fn window_background(bg: &presets::ActiveBackground) -> Background {
    window_background_with_alpha(bg, bg.opacity.unwrap_or(1.0))
}

pub(crate) fn window_background_opaque(bg: &presets::ActiveBackground) -> Background {
    window_background_with_alpha(bg, 1.0)
}

pub(crate) fn workspace_background(cx: &App) -> Background {
    match cx.try_global::<presets::ActiveBackground>() {
        Some(bg) => window_background(bg),
        None => cx.theme().background.into(),
    }
}

pub(crate) fn overlay_background(cx: &App) -> Background {
    match cx.try_global::<presets::ActiveBackground>() {
        Some(bg) => window_background_opaque(bg),
        None => cx.theme().background.alpha(1.0).into(),
    }
}

fn window_background_with_alpha(bg: &presets::ActiveBackground, alpha: f32) -> Background {
    let stop = |c: u32| -> Hsla {
        let mut h: Hsla = rgb(c).into();
        h.a = alpha;
        h
    };
    match bg.fill {
        Fill::Solid(c) => stop(c).into(),
        Fill::Vertical { top, bottom } => linear_gradient(
            180.,
            linear_color_stop(stop(top), 0.),
            linear_color_stop(stop(bottom), 1.),
        ),
        Fill::Horizontal { left, right } => linear_gradient(
            90.,
            linear_color_stop(stop(left), 0.),
            linear_color_stop(stop(right), 1.),
        ),
    }
}

pub(crate) fn workspace_surface_color(cx: &App) -> Hsla {
    translucent_surface(cx.theme().sidebar, cx)
}

pub(crate) fn rail_surface_color(cx: &App) -> Hsla {
    let base: Hsla = cx
        .try_global::<presets::Surfaces>()
        .map(|s| rgb(s.rail.base).into())
        .unwrap_or_else(|| cx.theme().sidebar);
    translucent_surface(base, cx)
}

fn translucent_surface(base: Hsla, cx: &App) -> Hsla {
    let Some(opacity) = cx
        .try_global::<presets::ActiveBackground>()
        .and_then(|bg| bg.opacity)
        .filter(|opacity| *opacity < 1.0)
    else {
        return base;
    };
    let tint_alpha = if cfg!(target_os = "windows") {
        0.15 * (1.0 - opacity)
    } else {
        0.15
    };
    base.alpha(tint_alpha)
}

pub(crate) fn resolved_window_backdrop(cx: &App) -> BackdropAppearance {
    let config = cx.global::<Config>();
    let theme = presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
    let blur = config.window_blur.unwrap_or(theme.blur);
    let opacity = effective_window_opacity(config, &theme, blur);
    window_appearance(config.window_backdrop, blur, opacity)
}

pub(crate) fn background_appearance(cx: &App) -> WindowBackgroundAppearance {
    resolved_window_backdrop(cx).as_gpui()
}

#[allow(dead_code)]
pub(crate) fn sync_window_backdrop(window: &Window, cx: &mut App) -> bool {
    let appearance = resolved_window_backdrop(cx);
    apply_backdrop_gated(window, appearance, cx)
}

pub(crate) fn replay_window_backdrop(window: &Window, cx: &mut App) -> bool {
    #[cfg(target_os = "windows")]
    {
        let appearance = resolved_window_backdrop(cx);
        let _ = take_appearance_change(window, appearance, cx);
        apply_window_backdrop(window, appearance);
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (window, cx);
        false
    }
}

pub(crate) fn apply_window_backdrop(window: &Window, appearance: BackdropAppearance) {
    window.set_background_appearance(appearance.as_gpui());
    #[cfg(target_os = "windows")]
    crate::ui::backdrop::sync_native_material(window, appearance, windows_build_number());
}

fn apply_backdrop_gated(window: &Window, appearance: BackdropAppearance, cx: &mut App) -> bool {
    if take_appearance_change(window, appearance, cx) {
        apply_window_backdrop(window, appearance);
        return true;
    }
    false
}

/// Install the configured preset as the live theme: the native appearance,
/// the per-window backdrop, then the shared theme globals and chrome face in
/// `lyrel_ui_base::presentation` (which the terminal client's tests also
/// install directly). When the resolved preset's colors changed and motion
/// is allowed, the install is driven by `theme_transition` as a crossfade
/// from the colors on screen — every window and every terminal surface move
/// together, and reduced motion (or the first install) lands in one step.
pub(crate) fn apply_theme(mut window: Option<&mut Window>, cx: &mut App) {
    let follow = cx.global::<Config>().theme_follow_system;
    if follow {
        sync_native_appearance(None);
        #[cfg(target_os = "macos")]
        lyrel_ui_base::presentation::refresh_system_appearance(cx);
    }
    let theme = presets::by_id(cx, &lyrel_ui_base::presentation::effective_preset_id(cx));
    let config = cx.global::<Config>();
    let blur = config.window_blur.unwrap_or(theme.blur);
    // A material needs some translucency to be visible; without an explicit
    // opacity override it defaults to SYSTEM_MATERIAL_OPACITY instead of
    // 1.0. Derived from the *resolved* appearance so old builds where
    // Blur/Acrylic fall back to plain transparency stay opaque by default.
    let fill_opacity = effective_window_opacity(config, &theme, blur);
    if !follow {
        sync_native_appearance(Some(theme.dark));
    }
    let backdrop = config.window_backdrop;

    if let Some(window) = window.as_deref_mut() {
        let appearance = window_appearance(backdrop, blur, fill_opacity);
        apply_backdrop_gated(window, appearance, cx);
        // Opacity, blur and backdrop are app-wide settings, but they are
        // changed from whichever window the settings page is in — its own,
        // now. Hand the same appearance to every other window too. The one
        // being updated refuses a nested update, and was handled above.
        for other in cx.windows() {
            let _ = other.update(cx, |_, window, cx| {
                apply_backdrop_gated(window, appearance, cx);
            });
        }
    }

    let material = material_active(backdrop, blur);
    if matches!(
        theme_transition::plan(theme.clone(), material, cx),
        theme_transition::ThemePlan::InstallNow
    ) {
        #[cfg(target_os = "macos")]
        let theme_window = window.as_deref_mut();
        #[cfg(not(target_os = "macos"))]
        let theme_window = window;
        lyrel_ui_base::presentation::install_preset_theme(theme_window, cx, &theme, material);
    }

    #[cfg(target_os = "macos")]
    if let Some(window) = window {
        window.set_traffic_light_position(crate::ui::window_chrome::traffic_light_position());
    }
}

pub(crate) use lyrel_ui_base::presentation::refresh_system_appearance;

pub(crate) fn apply_cursor_hide_mode(cx: &mut App) {
    let mode = if cx.global::<Config>().mouse_hide_while_typing {
        gpui_kit::CursorHideMode::OnTypingAndAction
    } else {
        gpui_kit::CursorHideMode::Never
    };
    cx.set_cursor_hide_mode(mode);
}

#[cfg(target_os = "macos")]
fn sync_native_appearance(dark: Option<bool>) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication,
    };

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let appearance = dark.and_then(|dark| {
        let name = unsafe {
            if dark {
                NSAppearanceNameDarkAqua
            } else {
                NSAppearanceNameAqua
            }
        };
        NSAppearance::appearanceNamed(name)
    });
    NSApplication::sharedApplication(mtm).setAppearance(appearance.as_deref());
}

#[cfg(not(target_os = "macos"))]
fn sync_native_appearance(_dark: Option<bool>) {}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::TestAppContext;
    use lyrel_ui_base::presentation::{SystemAppearance, effective_preset_id, system_dark};

    #[gpui_kit::test]
    fn effective_preset_follows_the_cached_system_appearance(cx: &mut TestAppContext) {
        cx.update(|cx| {
            cx.set_global(Config(lyrel_ui_base::config::CoreConfig {
                theme_follow_system: true,
                theme_preset_light: "light-slot".into(),
                theme_preset_dark: "dark-slot".into(),
                ..Default::default()
            }));

            cx.set_global(SystemAppearance { dark: false });
            assert!(!system_dark(cx));
            assert_eq!(effective_preset_id(cx), "light-slot");

            cx.set_global(SystemAppearance { dark: true });
            assert!(system_dark(cx));
            assert_eq!(effective_preset_id(cx), "dark-slot");

            cx.global_mut::<Config>().theme_follow_system = false;
            assert_eq!(effective_preset_id(cx), Config::default().theme_preset);
        });
    }
}
