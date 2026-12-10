use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde::{Deserialize, Serialize};

pub use crate::core::lsp::{
    BUILTIN_LSP_PRESETS, BuiltinLspPreset, COMMON_LSP_LANGUAGES, CommonLspLanguage,
    LspActivationMode, LspLanguageConfig, LspServerConfig, LspServerHostOverride,
    SemanticTokensMode, builtin_lsp_preset, candidate_servers_for_language,
    default_primary_server_for_language, lsp_host_key, lsp_workspace_key, presets_for_language,
    resolve_local_command_on_path,
};

/// Actual translation languages; `system` is a selection mode, not a locale.
pub const SUPPORTED_GUI_LANGUAGES: &[&str] = &["en", "zh-CN"];

/// Normalize a stored selection without consulting the operating system.
pub fn normalize_gui_language(code: &str) -> &'static str {
    match code {
        "system" => "system",
        "zh-CN" => "zh-CN",
        _ => "en",
    }
}

/// Resolve a GUI selection against the OS's highest-priority UI language.
/// This never changes the persisted selection or the shell character locale.
pub fn resolve_gui_language(mode: &str, system_ui_language: Option<&str>) -> &'static str {
    match normalize_gui_language(mode) {
        "system" => {
            let Some(tag) = system_ui_language else {
                return "en";
            };
            let mut subtags = tag.split(['-', '_']);
            if !subtags
                .next()
                .is_some_and(|language| language.eq_ignore_ascii_case("zh"))
            {
                return "en";
            }
            let mut region = None;
            for subtag in subtags {
                if subtag.len() == 4 && subtag.bytes().all(|ch| ch.is_ascii_alphabetic()) {
                    return if subtag.eq_ignore_ascii_case("Hans") {
                        "zh-CN"
                    } else {
                        "en"
                    };
                }
                if subtag.len() == 2 && subtag.bytes().all(|ch| ch.is_ascii_alphabetic()) {
                    region = Some(subtag);
                }
                if subtag.len() == 1 {
                    break;
                }
            }
            if region.is_some_and(|region| {
                region.eq_ignore_ascii_case("CN") || region.eq_ignore_ascii_case("SG")
            }) {
                "zh-CN"
            } else {
                "en"
            }
        }
        fixed => fixed,
    }
}

#[derive(Default, Clone, Eq, PartialEq, Hash)]
pub struct FontFeatures(pub Arc<Vec<(String, u32)>>);

impl FontFeatures {
    pub fn tag_value_list(&self) -> &[(String, u32)] {
        self.0.as_slice()
    }

    pub fn is_calt_enabled(&self) -> Option<bool> {
        self.0
            .iter()
            .find(|(feature, _)| feature == "calt")
            .map(|(_, value)| *value == 1)
    }
}

impl std::fmt::Debug for FontFeatures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("FontFeatures");
        for (tag, value) in self.tag_value_list() {
            debug.field(tag, value);
        }
        debug.finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(untagged)]
enum FeatureValue {
    Bool(bool),
    Number(serde_json::Number),
}

fn is_valid_feature_tag(tag: &str) -> bool {
    tag.len() == 4 && tag.chars().all(|c| c.is_ascii_alphanumeric())
}

impl<'de> serde::Deserialize<'de> for FontFeatures {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        use serde::de::{MapAccess, Visitor};

        struct FontFeaturesVisitor;

        impl<'de> Visitor<'de> for FontFeaturesVisitor {
            type Value = FontFeatures;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a map of font features")
            }

            fn visit_map<M>(self, mut access: M) -> Result<Self::Value, M::Error>
            where
                M: MapAccess<'de>,
            {
                let mut feature_list = Vec::new();
                while let Some((key, value)) =
                    access.next_entry::<String, Option<FeatureValue>>()?
                {
                    if !is_valid_feature_tag(&key) {
                        log::error!("Incorrect font feature tag: {key}");
                        continue;
                    }
                    let Some(value) = value else { continue };
                    match value {
                        FeatureValue::Bool(enable) => {
                            feature_list.push((key, u32::from(enable)));
                        }
                        FeatureValue::Number(value) => match value.as_u64() {
                            Some(value) => feature_list.push((key, value as u32)),
                            None => {
                                log::error!(
                                    "Incorrect font feature value {value} for feature tag {key}"
                                );
                                continue;
                            }
                        },
                    }
                }
                Ok(FontFeatures(Arc::new(feature_list)))
            }
        }

        deserializer.deserialize_map(FontFeaturesVisitor)
    }
}

impl serde::Serialize for FontFeatures {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(None)?;
        for (tag, value) in self.tag_value_list() {
            map.serialize_entry(tag, value)?;
        }
        map.end()
    }
}

/// One action's line in `keybindings`.
///
/// The two shapes mean different things, so a save writes back whichever one
/// was read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(untagged)]
pub enum KeybindingOverride {
    /// `"NextTab": "cmd-shift-]"` — a chord *beside* the ones the action
    /// already has, the way VS Code, Zed and kitty read a line like it (#868).
    /// Empty unbinds the action, which is what `""` has always meant here.
    Add(String),
    /// `"NextTab": ["cmd-shift-]"]` — exactly these chords, replacing the
    /// default and the preset's. `[]` unbinds. This is what the Settings page
    /// writes, because recording a shortcut there sets it.
    Exact(Vec<String>),
}

/// Visibility of the title-bar, status-bar, and right-sidebar components on this desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[non_exhaustive]
#[serde(default)]
pub struct ToolbarVisibility {
    pub cpu: bool,
    pub ram: bool,
    pub gpu: bool,
    pub settings: bool,
    pub host: bool,
    pub path: bool,
    pub git: bool,
    pub running: bool,
    pub caffeine: bool,
    pub clock: bool,
    pub notifications: bool,
    pub panel_info: bool,
    pub panel_files: bool,
    pub panel_scm: bool,
    pub panel_github: bool,
    pub panel_sessions: bool,
    pub panel_monitor: bool,
    pub panel_browser: bool,
}

impl Default for ToolbarVisibility {
    fn default() -> Self {
        Self {
            cpu: true,
            ram: true,
            gpu: true,
            settings: true,
            host: true,
            path: true,
            git: true,
            running: true,
            caffeine: true,
            clock: true,
            notifications: true,
            panel_info: true,
            panel_files: true,
            panel_scm: true,
            panel_github: true,
            panel_sessions: true,
            panel_monitor: true,
            panel_browser: true,
        }
    }
}

impl ToolbarVisibility {
    pub fn right_panel_tool_visible(&self, tab: RightPanelTab) -> bool {
        match tab {
            RightPanelTab::Info => self.panel_info,
            RightPanelTab::Files | RightPanelTab::Search => self.panel_files,
            RightPanelTab::Scm => self.panel_scm,
            RightPanelTab::GitHub => self.panel_github,
            RightPanelTab::Sessions => self.panel_sessions,
            RightPanelTab::Monitor => self.panel_monitor,
            RightPanelTab::Browser => self.panel_browser,
        }
    }

    pub fn any_right_panel_tool_visible(&self) -> bool {
        self.panel_info
            || self.panel_files
            || self.panel_scm
            || self.panel_github
            || self.panel_sessions
            || self.panel_monitor
            || self.panel_browser
    }

    pub fn first_visible_right_panel_tool(&self) -> Option<RightPanelTab> {
        [
            RightPanelTab::Info,
            RightPanelTab::Files,
            RightPanelTab::Scm,
            RightPanelTab::GitHub,
            RightPanelTab::Sessions,
            RightPanelTab::Monitor,
            RightPanelTab::Browser,
        ]
        .into_iter()
        .find(|&tab| self.right_panel_tool_visible(tab))
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub font_family: String,
    pub font_fallbacks: Vec<String>,
    pub font_family_bold: Option<String>,
    pub font_family_italic: Option<String>,
    pub font_features: Option<FontFeatures>,
    /// macOS only: let CoreGraphics font smoothing thicken glyph strokes — by
    /// more the lighter the text, which is why light-on-dark looks bolder.
    /// On by default, because it is what every macOS app draws with.
    ///
    /// Off tells gpui's rasterizer not to dilate, so lyrel's glyphs are drawn
    /// at the face's own weight. `AppleFontSmoothing` is left alone, so menus
    /// and other natively drawn text keep the system's look (#1119). Applied
    /// at launch, so a change takes hold at the next one. Ignored elsewhere,
    /// where there is no such dilation to turn off.
    #[serde(default = "default_true")]
    pub font_thicken: bool,
    pub font_size: f32,
    pub line_height: f32,
    /// The interface's root font size, in pixels — everything outside the
    /// terminal grid is sized against it.
    ///
    /// It is the CSS-style `rem` the whole chrome is laid out in, not one
    /// label's size: raising it scales panel text, section headings and the
    /// spacing derived from them together. Its own default matches the size
    /// the chrome was drawn at, so an existing config renders unchanged.
    #[serde(default = "default_ui_font_size")]
    pub ui_font_size: f32,
    /// The face the chrome is drawn in; `None` is the system UI font.
    ///
    /// Only the chrome — the terminal grid keeps `font_family`. The
    /// struct-level `serde(default)` fills it in for a config written before
    /// the setting existed, and like every other optional key it is written
    /// out as `null` rather than dropped, so the file still lists what can be
    /// set by hand.
    pub ui_font_family: Option<String>,
    /// The face code/document editors are drawn in; `None` falls back to the
    /// theme's default monospace face.
    pub editor_font_family: Option<String>,
    /// Text size for code/document editors and diff views, in pixels.
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: f32,
    pub theme: String,
    pub theme_preset: String,
    pub theme_follow_system: bool,
    pub theme_preset_light: String,
    pub theme_preset_dark: String,
    #[serde(default = "default_true")]
    pub theme_legible_palette: bool,
    /// Opt-in: map hardcoded truecolor and 256-color terminal text to the
    /// active theme's ANSI palette during cell presentation only. Off by
    /// default so existing color fidelity is unchanged.
    #[serde(default)]
    pub terminal_force_theme_palette: bool,
    /// How much motion the application itself uses. Standard animation
    /// wrappers read the framework flag this drives; terminal content, shell
    /// programs and cursor protocols are untouched.
    ///
    /// Missing is [`MotionPreference::System`], so a config written before the
    /// setting existed follows the operating system without rewriting any
    /// other key.
    #[serde(default, deserialize_with = "de_lenient")]
    pub motion_preference: MotionPreference,
    pub window_opacity: Option<f32>,
    pub window_blur: Option<bool>,
    #[serde(default, deserialize_with = "de_lenient")]
    pub window_backdrop: WindowBackdrop,
    #[serde(default = "default_true")]
    pub dim_inactive_panes: bool,
    /// Padding and chrome density inside terminal panes.
    #[serde(default, deserialize_with = "de_lenient")]
    pub pane_density: PaneDensity,
    /// When the floating pane header / menu handle is visible.
    #[serde(default, deserialize_with = "de_lenient")]
    pub pane_header_visibility: PaneHeaderVisibility,
    /// Fill pane padding (and pane header) with the active full-screen TUI or
    /// OSC 11 program background color so TUIs blend cleanly into pane edges.
    #[serde(default)]
    pub fill_padding_with_program_colors: bool,
    /// Enable Tern Surface Protocol (TSP v1) native program surfaces in terminals.
    /// When disabled, Lyrel never replies to TSP `hello` handshakes and ignores
    /// incoming TSP APCs so programs (such as `omp`) fall back to ANSI rendering.
    #[serde(default = "default_true")]
    pub tsp_enabled: bool,
    /// Opt-in: draw a configurable border around the focused pane. Off by
    /// default so default pane framing is unchanged.
    #[serde(default)]
    pub active_pane_edge_highlight: bool,
    /// Optional `#rrggbb` border color for [`Self::active_pane_edge_highlight`].
    /// `None` follows the active theme's accent border color.
    #[serde(default)]
    pub active_pane_edge_color: Option<String>,
    /// Opacity for [`Self::active_pane_edge_highlight`], clamped to
    /// [`ACTIVE_PANE_EDGE_OPACITY_MIN`]..=[`ACTIVE_PANE_EDGE_OPACITY_MAX`].
    #[serde(default = "default_active_pane_edge_opacity")]
    pub active_pane_edge_opacity: f32,
    /// Lenient one entry at a time, for the same reason the nested keys below
    /// are: this is hand-edited, and it used to be all-or-nothing. A single
    /// value serde could not read — `"ActivateTab1": null`, a number, an object
    /// — failed the whole `Config`, which quarantines `config.json` and starts
    /// the app on built-in defaults; every rebinding in the file then read as
    /// its shipped default, and the next settings write persisted those
    /// defaults over what the user wrote (#901). A line that cannot be read is
    /// skipped with a warning, and the rest of the map still binds.
    #[serde(default, deserialize_with = "de_keybindings")]
    pub keybindings: HashMap<String, KeybindingOverride>,
    #[serde(default = "default_preset")]
    pub keybinding_preset: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default, deserialize_with = "de_shell")]
    pub shell: Option<ShellConfig>,
    /// Lenient on purpose: this is a hand-edited key with a nested shape, and a
    /// typo in one entry must not fail the whole `Config` and hand the user
    /// back defaults that the next settings write would then persist over what
    /// they wrote.
    #[serde(default, deserialize_with = "de_lenient")]
    pub custom_shells: Vec<CustomShell>,

    pub link_url: bool,
    /// Policy for links whose URL scheme launches another application
    /// (custom schemes outside `http`/`https`, such as `vscode://` or `mailto:`).
    #[serde(default, deserialize_with = "de_lenient")]
    pub external_link_policy: ExternalLinkPolicy,
    /// What a clicked file link opens in. `None` means the key predates this
    /// setting; [`Config::sanitize`] resolves it, and every reader should go
    /// through [`Config::file_open_mode`] rather than read it raw.
    #[serde(default, deserialize_with = "de_lenient")]
    pub link_file_open: Option<LinkFileOpen>,
    pub link_file_command: Option<String>,
    pub ssh_loopback_forward: bool,
    /// Whether remote panes may read the local system clipboard via OSC 52 /
    /// OSC 5522. Authorized independently from remote clipboard writes and
    /// defaults to `false` so remote programs cannot exfiltrate clipboard
    /// contents unless explicitly enabled (#550).
    #[serde(default)]
    pub allow_remote_clipboard_read: bool,
    pub cursor_blink: bool,
    pub scrollback_limit: usize,
    #[serde(default, deserialize_with = "de_lenient")]
    pub new_tab_position: NewTabPosition,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default)]
    pub sidebar_collapsed: bool,
    #[serde(default)]
    pub right_panel_visible: bool,
    #[serde(default = "default_right_panel_width")]
    pub right_panel_width: f32,
    #[serde(default, deserialize_with = "de_lenient")]
    pub right_panel_tab: RightPanelTab,
    /// Global, not per-overlay — the same call VS Code's
    /// `diffEditor.renderSideBySide` makes.
    #[serde(default, deserialize_with = "de_lenient")]
    pub diff_view: DiffViewMode,
    /// How much detail to paint in the content-aware code view.
    #[serde(default, deserialize_with = "de_lenient")]
    pub diff_content_preset: DiffContentPreset,
    /// How the code / diff surface shares the window with the terminal — for a
    /// tab that has not been told otherwise. The choice itself is per tab, made
    /// on the document header's context menu; this is the value a fresh tab
    /// starts from, and therefore the one every untold tab is still reading,
    /// which is why the menu never writes it.
    #[serde(default, deserialize_with = "de_lenient")]
    pub document_layout: DocumentLayout,
    /// The share of the terminal column — the flex area between the sidebar and
    /// the right panel — the document column takes when docked. The named
    /// widths land on a third, a half and two thirds; a drag leaves whatever it
    /// leaves, held to [`DOCUMENT_RATIO_MIN`]..=[`DOCUMENT_RATIO_MAX`]. Live
    /// layout narrows it further when the terminal's floor needs the width.
    #[serde(default = "default_document_ratio")]
    pub document_ratio: f32,
    /// The source control panel's history section starts collapsed: a graph
    /// unfurling the first time someone opens the panel is a worse first
    /// impression than one they asked for.
    #[serde(default)]
    pub scm_graph_expanded: bool,
    /// Whether the source control panel lists changed files as a directory
    /// tree rather than one flat run per group. Off by default: the flat list
    /// is what a handful of changes reads best as, and the tree is for the
    /// agent run that touched sixty files across a dozen modules.
    #[serde(default)]
    pub scm_changes_tree: bool,
    /// Whether a file opens in the code panel with soft wrap on. Not a
    /// setting anyone picks up front: it is whatever the status bar's Wrap
    /// toggle (or `ToggleDocumentWrap`) was last left at, so the next file
    /// opens the way the last one was being read.
    #[serde(default)]
    pub editor_soft_wrap: bool,
    /// Whether the code editor marks lines that differ from the file's
    /// staged (index) version in its gutter. On by default; flipped by the
    /// `ToggleEditorGitGutter` command and remembered like
    /// [`Self::editor_soft_wrap`].
    #[serde(default = "default_true")]
    pub editor_git_gutter: bool,
    /// Whether dirty, already-persisted files are saved automatically after a
    /// short idle delay (never auto-saves untitled buffers or unresolved disk
    /// conflicts, and never triggers Format on save). Off by default.
    #[serde(default)]
    pub editor_auto_save: bool,
    /// Whether explicit saves (`Cmd+S` / `Ctrl+S`) run the language's
    /// configured LSP formatter before writing to disk. Never runs during
    /// Auto save. Off by default.
    #[serde(default)]
    pub editor_format_on_save: bool,
    /// Whether LSP Semantic Highlighting layers on top of syntax highlighting
    /// (`combined`, default) or is turned `off`.
    #[serde(default, deserialize_with = "de_lenient")]
    pub editor_semantic_tokens: SemanticTokensMode,
    /// Whether Git Diff and content-aware Diff views apply syntax highlighting.
    /// On by default.
    #[serde(default = "default_true")]
    pub editor_diff_syntax_highlight: bool,
    /// Global default Language Server Activation Mode for local workspaces
    /// (`auto` default, `on_demand`, or `off`).
    #[serde(
        default = "default_lsp_local_mode",
        deserialize_with = "de_lsp_local_mode"
    )]
    pub lsp_local_mode: LspActivationMode,
    /// Global default Language Server Activation Mode for remote workspaces
    /// (`on_demand` default, `auto`, or `off`).
    #[serde(default, deserialize_with = "de_lenient")]
    pub lsp_remote_mode: LspActivationMode,
    /// Seconds an idle language server stays alive after its last document
    /// closes; `None` disables idle shutdown. Defaults to `Some(60)`.
    #[serde(default = "default_lsp_idle_shutdown_secs")]
    pub lsp_idle_shutdown_secs: Option<u64>,
    /// User-defined language servers and built-in preset overrides. Stored
    /// strictly in global `config.json` — never read from repository files.
    #[serde(default, deserialize_with = "de_lenient")]
    pub lsp_servers: BTreeMap<String, LspServerConfig>,
    /// Per-language primary server, optional additional servers, and preferred
    /// formatter overrides.
    #[serde(default, deserialize_with = "de_lenient")]
    pub lsp_languages: BTreeMap<String, LspLanguageConfig>,
    /// Persisted per-workspace LSP opt-in decisions keyed by
    /// [`lsp_workspace_key`].
    #[serde(default, deserialize_with = "de_lenient")]
    pub lsp_workspace_opt_in: BTreeMap<String, bool>,
    /// Whether the sidebar files tabs nobody pinned into groups of its own —
    /// by repository, and by host for an SSH pane. Off, those tabs sit in one
    /// flat list below the pinned groups, which are the user's and show
    /// either way.
    #[serde(default = "default_true")]
    pub sidebar_auto_grouping: bool,
    /// Shared delivery timing for every desktop and sound channel —
    /// Never / When unfocused / Always. The activity rows
    /// ([`program_activity`]) and terminal events
    /// ([`terminal_notifications`]) open a channel; this decides whether it
    /// may interrupt right now. Kept key-for-key from before the matrix, so
    /// an existing preference carries over untouched.
    #[serde(default, deserialize_with = "de_lenient")]
    pub notify_on_command_finish: NotifyMode,
    pub check_for_updates: bool,
    /// The activity matrix: tab, desktop, sound and badge channels for
    /// Running, Waiting, Ended and Failed — see [`ProgramActivity`].
    #[serde(default)]
    pub program_activity: ProgramActivity,
    /// One-time migration marker for the system-badge column (#397). The
    /// activity matrix (#396) wrote `badge: false` for every row before the
    /// column existed; a config without this marker gets the approved
    /// Waiting/Failed badge defaults once, then the key is saved as true.
    #[serde(default)]
    pub badge_defaults_applied: bool,
    /// Separate desktop delivery for ordinary command results and explicit
    /// OSC notices — see [`TerminalNotifications`].
    #[serde(default)]
    pub terminal_notifications: TerminalNotifications,
    /// Volume for notification alert sounds (`0.0` = muted, `1.0` = full).
    #[serde(default = "default_notification_volume")]
    pub notification_volume: f32,
    /// Where floating in-app notices anchor inside the terminal area.
    #[serde(default, deserialize_with = "de_lenient")]
    pub notification_position: NotificationPosition,
    /// Whether tabs with a blocked/waiting program or agent pulse their
    /// indicator in the sidebar. Still yields to `MotionPreference::Reduce`.
    #[serde(default = "default_true")]
    pub animate_blocked_tabs: bool,
    /// Whether a found update is fetched and verified before the user asks for
    /// it. On by default: it turns "spend five minutes downloading" into "press
    /// restart", which is the whole difference between an update people apply
    /// and one they postpone forever. Nothing is ever *installed* without an
    /// explicit choice — the staged package waits in Settings.
    ///
    /// Worth turning off on a metered connection: the packages run 25–30 MB and
    /// a check happens every six hours.
    #[serde(default = "default_true")]
    pub auto_download_updates: bool,
    /// Whether the GUI puts the bundled `lyrel` CLI on PATH at launch (see
    /// `core::cli_install`). On by default: the CLI is the agent-facing half of
    /// this product and is worth nothing sitting unreachable inside the bundle.
    /// Off is for people who keep their own `lyrel` — a `cargo install` build, a
    /// package manager's copy — and do not want it shadowed.
    #[serde(default = "default_true")]
    pub install_cli_on_path: bool,
    /// GUI-only selection mode: `system`, `en`, or `zh-CN`.
    /// CLI output stays English so agent/script integrations are stable.
    #[serde(default = "default_gui_language")]
    pub gui_language: String,
    #[serde(default = "default_notify_threshold_secs")]
    pub notify_threshold_secs: u64,
    #[serde(default = "default_true")]
    pub restore_session: bool,
    /// Persist encrypted terminal cold history (`cold-v1.bin`) and allow terminal
    /// hibernation. Set to `false` for strict memory-only privacy mode.
    #[serde(default = "default_true")]
    pub disk_history: bool,
    /// When closing a tab or a pane asks first — see [`ConfirmClose`].
    #[serde(default, deserialize_with = "de_lenient")]
    pub confirm_close: ConfirmClose,
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    pub toolbar: ToolbarVisibility,
    /// Per-host preferred GPU device id for Activity Monitor and titlebar
    /// metrics. Absent key means automatic (busiest GPU).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub monitor_gpu_by_host: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "de_lenient")]
    pub bell: BellMode,
    /// Whether lyrel edits the shell prompt itself. On by default: the inline
    /// editor is what gives a prompt selection, undo, a completion menu and the
    /// fuzzy history — none of which a shell's own line editor offers.
    ///
    /// Off hands every keystroke at the prompt straight to the PTY, so zsh's
    /// ZLE / readline / fish own editing again and the keybindings written in a
    /// dotfile work exactly as they do outside lyrel. Shell integration itself
    /// stays on: prompt boundaries, cwd, exit status and notifications are
    /// unaffected. `tab_completion` and `history_search` are lyrel's own menus,
    /// so both are moot while this is off.
    #[serde(default = "default_true")]
    pub prompt_editor: bool,
    #[serde(default = "default_true")]
    pub tab_completion: bool,
    #[serde(default = "default_true")]
    pub history_search: bool,

    #[serde(default, deserialize_with = "de_lenient")]
    pub cursor_style: CursorStyle,
    /// The caret's shape while the shell waits at a prompt, whether lyrel's
    /// inline editor or the shell's own line editor draws it. `follow` keeps
    /// `cursor_style` everywhere; any other value leaves `cursor_style` to the
    /// programs the shell runs, which is how kitty and ghostty put a bar at
    /// the prompt and a block inside a TUI that never sets a shape itself.
    #[serde(default, deserialize_with = "de_lenient")]
    pub prompt_cursor_style: PromptCursorStyle,
    /// Opt-in: ignore application DECSCUSR cursor-style escape sequences and
    /// always present the user's configured cursor style. Off by default.
    #[serde(default)]
    pub terminal_force_cursor_style: bool,
    /// Where short terminal output anchors vertically within the viewport.
    /// Defaults to [`TerminalAnchor::Top`] so existing layout is unchanged.
    #[serde(default, deserialize_with = "de_lenient")]
    pub terminal_anchor: TerminalAnchor,

    pub macos_option_as_alt: bool,
    /// Optional Ctrl+J / Ctrl+K down/up navigation in Search Everywhere and
    /// list pickers when list navigation has focus (never while composing IME
    /// or inside terminal panes). Off by default so Ctrl+K keeps its standard
    /// delete-to-end-of-line editing behavior.
    #[serde(default)]
    pub picker_ctrl_jk_navigation: bool,
    pub mouse_hide_while_typing: bool,
    pub focus_follows_mouse: bool,
    pub mouse_scroll_multiplier: f32,
    /// Spread a wheel detent over several frames instead of jumping the whole
    /// distance at once. Trackpad gestures are left alone — they are already a
    /// continuous stream, and animating one would just add lag.
    #[serde(default = "default_true")]
    pub smooth_scroll: bool,
    #[serde(default = "default_true")]
    pub mouse_reporting: bool,
    /// Which modifier turns the wheel into a font zoom over a terminal.
    ///
    /// Off by default. It used to be the platform modifier, but on macOS that
    /// is ⌘, a key people are holding half the time for something else
    /// entirely, so the font jumped size while they scrolled (#668). ⌘+ / ⌘−
    /// still zoom; this only opts the wheel in.
    #[serde(default, deserialize_with = "de_lenient")]
    pub mouse_zoom_modifier: MouseZoomModifier,
    pub clipboard_trim_trailing_spaces: bool,
    pub copy_on_select: bool,
    /// Optional HTTP/SOCKS proxy for lyrel's *own* update checks and release
    /// downloads; when set it is tried before the system proxy and the environment.
    /// Programs running in a pane are unaffected — they inherit their proxy
    /// from their own environment, as in any other terminal.
    ///
    /// Normalised by [`Config::sanitize`], so `Some` always means a non-blank
    /// value. Examples: `http://127.0.0.1:7890`, `socks5://127.0.0.1:1080`.
    #[serde(default)]
    pub http_proxy: Option<String>,
    #[serde(default = "default_true")]
    pub smart_select: bool,
    #[serde(default = "default_word_separators")]
    pub word_separators: String,
    #[serde(default, deserialize_with = "de_lenient")]
    pub startup_mode: StartupMode,
    #[serde(default = "default_true")]
    pub remember_window_size: bool,

    #[serde(default)]
    pub working_directory: WorkingDirectory,
    #[serde(default)]
    pub env: HashMap<String, String>,

    /// The saved SSH hosts. They live in [`SERVERS_FILE`], not in
    /// `config.json` (#911): people sync `config.json` between machines for its
    /// colours and keys, and a list of servers is not something every machine
    /// should carry. Still read from `config.json` so [`Config::load`] can
    /// move an older file's hosts across, never written back to it.
    #[serde(default, skip_serializing)]
    pub ssh_profiles: Vec<crate::core::ssh_profile::SshProfile>,
    #[serde(default = "default_true")]
    pub verify_host_keys: bool,
    #[serde(default)]
    pub ssh_warn_on_close: bool,
    /// Explicit local authorization to query the system SSH Agent for loaded
    /// public key metadata in SSH settings (#567). Independent from per-host
    /// `SshProfile::agent_forward`: authorizing local status inspection never
    /// forwards SSH agent credentials to remote hosts.
    #[serde(default)]
    pub ssh_agent_status_authorized: bool,
    /// How often each saved host is used, keyed by its id — which means
    /// nothing without the hosts it counts, so it lives in [`SERVERS_FILE`]
    /// beside them.
    #[serde(default, skip_serializing)]
    pub ssh_profile_frecency: HashMap<uuid::Uuid, ProfileUsage>,
    /// How often and how lately each shell was opened from the New Tab menu
    /// or its palette command, keyed by the label the inventory shows it
    /// under. Orders the menu's short list of shells the way
    /// `ssh_profile_frecency` orders its hosts.
    #[serde(default)]
    pub shell_frecency: HashMap<String, ProfileUsage>,

    #[serde(default)]
    pub command_frecency: HashMap<String, ProfileUsage>,

    #[serde(default)]
    pub agent_commands: HashMap<String, String>,
    /// The command line a quick launch types for an agent, keyed by its slug:
    /// `{"omp": "omp --model selected"}`. An agent with no
    /// entry is launched as its bare binary. A wrapper named here is detected
    /// as that agent without an `agent_commands` entry of its own.
    #[serde(default)]
    pub agent_launch: HashMap<String, String>,
    /// How often and how recently each agent (by slug) was launched or seen
    /// running — what orders the quick-launch commands and picks the agent
    /// "New Agent Tab" opens.
    #[serde(default)]
    pub agent_frecency: HashMap<String, ProfileUsage>,
    /// Approved `.lyrel/setup` scripts: repo (`worktree::setup::trust_key`) to
    /// the sha256 of the content approved. A changed script asks again.
    #[serde(default)]
    pub worktree_setup_trust: HashMap<String, String>,
    /// Past agent sessions taken out of the search's Sessions tab, as
    /// `<agent slug>:<session id>`. Only the listing forgets them; the
    /// agent's own history is not touched.
    #[serde(default)]
    pub hidden_agent_sessions: BTreeSet<String>,
    #[serde(default = "default_true")]
    pub restore_agent_sessions: bool,
    /// Give each pane its own shell history instead of one file every pane
    /// appends to and reads back.
    ///
    /// Seeded from the shell's real history file, so a new pane is not blank,
    /// and merged back into it when the pane closes, so nothing typed is lost.
    /// Off by default because shared history is what a terminal has always
    /// done, and someone who has not asked for the change would experience it
    /// as their history mysteriously forgetting the other window.
    #[serde(default)]
    pub per_pane_history: bool,

    /// This instance is the stand-in for a file that could not be read or
    /// parsed: `load` kept a copy aside and handed back defaults. Never
    /// serialized — it describes how the file *load* went, not a setting —
    /// and it makes [`Config::save`] refuse to run, because writing these
    /// defaults back over the user's hand-edited file is how one typo becomes
    /// permanent data loss (#537). Cleared only by a load that parses.
    #[serde(skip)]
    pub quarantined: bool,
    /// [`SERVERS_FILE`] is there but could not be read or parsed. The hosts
    /// in hand are not the ones in it, so [`Config::save`] refuses to run
    /// rather than write them over it — the same rule, for the same reason,
    /// as [`Self::quarantined`].
    #[serde(skip)]
    pub servers_unreadable: bool,
}

/// Where the saved SSH hosts live, beside `config.json` (#911).
pub const SERVERS_FILE: &str = "servers.json";

/// What [`SERVERS_FILE`] holds. The keys are the ones `config.json` used to
/// carry, so a hand-moved block pastes straight across.
#[derive(Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct ServersFile {
    ssh_profiles: Vec<crate::core::ssh_profile::SshProfile>,
    ssh_profile_frecency: HashMap<uuid::Uuid, ProfileUsage>,
}

#[derive(Serialize)]
struct ServersFileRef<'a> {
    ssh_profiles: &'a [crate::core::ssh_profile::SshProfile],
    ssh_profile_frecency: &'a HashMap<uuid::Uuid, ProfileUsage>,
}

/// Reads saved SSH hosts without modifying or migrating the settings files.
pub fn saved_ssh_profiles() -> Option<Vec<crate::core::ssh_profile::SshProfile>> {
    let text = std::fs::read_to_string(config_path(SERVERS_FILE)?).ok()?;
    Some(
        serde_json::from_str::<ServersFile>(strip_bom(&text))
            .ok()?
            .ssh_profiles,
    )
}

/// Whether a `config.json` still carries the keys that moved to
/// [`SERVERS_FILE`] — the cue for the one-time move.
#[derive(Deserialize)]
struct LegacyServerKeys {
    #[serde(default)]
    ssh_profiles: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    ssh_profile_frecency: Option<serde::de::IgnoredAny>,
}

fn has_legacy_server_keys(text: &str) -> bool {
    serde_json::from_str::<LegacyServerKeys>(strip_bom(text))
        .is_ok_and(|keys| keys.ssh_profiles.is_some() || keys.ssh_profile_frecency.is_some())
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ProfileUsage {
    pub count: u32,
    pub last_used: u64,
}

impl ProfileUsage {
    pub fn score(&self, now: u64) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let age_days = now.saturating_sub(self.last_used) as f64 / 86_400.0;
        self.count as f64 / (1.0 + age_days / 7.0)
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkingDirectory {
    #[serde(deserialize_with = "de_lenient")]
    pub strategy: WdStrategy,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WdStrategy {
    #[default]
    Inherit,
    Home,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StartupMode {
    #[default]
    Normal,
    Maximized,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorStyle {
    #[default]
    Block,
    Bar,
    Underline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PromptCursorStyle {
    #[default]
    Follow,
    Block,
    Bar,
    Underline,
}

impl PromptCursorStyle {
    /// The shape this names, or `None` when the prompt follows `cursor_style`.
    pub fn shape(self) -> Option<CursorStyle> {
        match self {
            Self::Follow => None,
            Self::Block => Some(CursorStyle::Block),
            Self::Bar => Some(CursorStyle::Bar),
            Self::Underline => Some(CursorStyle::Underline),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum TerminalAnchor {
    #[default]
    Top,
    Bottom,
}

pub const ACTIVE_PANE_EDGE_OPACITY_MIN: f32 = 0.1;
pub const ACTIVE_PANE_EDGE_OPACITY_MAX: f32 = 1.0;
pub const ACTIVE_PANE_EDGE_OPACITY_DEFAULT: f32 = 0.75;

fn default_active_pane_edge_opacity() -> f32 {
    ACTIVE_PANE_EDGE_OPACITY_DEFAULT
}

/// Parses a `#rrggbb` or `rrggbb` hex color into RGB bytes.
pub fn parse_hex_rgb(raw: &str) -> Option<(u8, u8, u8)> {
    let trimmed = raw.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    Some((
        ((value >> 16) & 0xff) as u8,
        ((value >> 8) & 0xff) as u8,
        (value & 0xff) as u8,
    ))
}

/// Normalizes a hex color string to canonical lowercase `#rrggbb`, returning
/// `None` if blank or invalid.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let (r, g, b) = parse_hex_rgb(raw)?;
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NewTabPosition {
    #[default]
    AfterCurrent,
    End,
}

/// Padding and chrome density inside terminal panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaneDensity {
    #[default]
    Comfortable,
    Compact,
}

/// Visibility mode for the pane header / menu handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PaneHeaderVisibility {
    Always,
    #[default]
    ShowOnHover,
    Hidden,
}

/// The user's application motion policy.
///
/// `System` is the missing-value default: the application reads the operating
/// system's reduced-motion preference at startup and window reactivation. The
/// remaining variants are explicit overrides that survive system changes until
/// the user switches back: `Reduce` disables all motion (`0×`), while `Snappy`
/// (`0.5×`), `Fast` (`0.75×`), and `Allow` (`1.0×`) enable motion at the
/// corresponding duration scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MotionPreference {
    #[default]
    System,
    Reduce,
    Snappy,
    Fast,
    Allow,
}

/// Native window backdrop material for the Windows GUI. Other platforms retain
/// the value for config synchronization but do not use it for rendering.
/// `Auto` keeps the legacy behavior where theme blur decides between blurred
/// and plain translucent, `Blur` explicitly requests classic WCA acrylic, the
/// material variants fall back to acrylic or plain translucency on older builds
/// inside `src/ui/theme.rs`, and `Off` never requests a material.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowBackdrop {
    #[default]
    Auto,
    Blur,
    Mica,
    MicaAlt,
    Acrylic,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotifyMode {
    Never,
    #[default]
    Unfocused,
    Always,
}

impl NotifyMode {
    /// Whether a notification goes out, given whether the reader is already
    /// watching what it is about.
    pub fn allows(self, watched: bool) -> bool {
        match self {
            NotifyMode::Never => false,
            NotifyMode::Unfocused => !watched,
            NotifyMode::Always => true,
        }
    }
}

/// One row of the notification activity matrix: the structured program
/// states a pane reports (OSC 7501 program records, coding-agent session
/// status). `Running` is a state, not a result; `Ended` and `Failed` are
/// mutually exclusive for any single result — a result enters exactly one
/// of the two, never both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivityState {
    Running,
    Waiting,
    Ended,
    Failed,
}

impl ActivityState {
    /// The matrix row a retained program record belongs to. `Idle` has no
    /// row — it reports the absence of activity rather than an activity.
    pub fn of_program(state: crate::core::program_status::ProgramState) -> Option<Self> {
        use crate::core::program_status::ProgramState;
        match state {
            ProgramState::Idle => None,
            ProgramState::Working => Some(Self::Running),
            ProgramState::Blocked => Some(Self::Waiting),
            ProgramState::Done => Some(Self::Ended),
            ProgramState::Error => Some(Self::Failed),
        }
    }

    /// The matrix row an agent session status belongs to. A settled turn's
    /// authoritative outcome decides between `Ended` and `Failed`; a turn
    /// that ended without a reported failure ended.
    pub fn of_agent(
        status: crate::core::cli_agent::AgentStatus,
        outcome: Option<crate::core::cli_agent::AgentOutcome>,
    ) -> Option<Self> {
        use crate::core::cli_agent::{AgentOutcome, AgentStatus};
        match status {
            AgentStatus::Idle => None,
            AgentStatus::Working => Some(Self::Running),
            AgentStatus::Waiting => Some(Self::Waiting),
            AgentStatus::Done => Some(match outcome {
                Some(AgentOutcome::Failed | AgentOutcome::Rejected) => Self::Failed,
                _ => Self::Ended,
            }),
        }
    }
}

/// What one activity row may do. `tab` drives the tab strip's own marks,
/// `desktop` the OS banner, `sound` the alert sound and `badge` the platform
/// count on the app's own icon: the number of distinct terminal tabs whose
/// panes currently qualify for that row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ActivityChannels {
    #[serde(default = "default_true")]
    pub tab: bool,
    #[serde(default = "default_true")]
    pub desktop: bool,
    pub sound: bool,
    /// Whether a tab with this activity counts once toward the app icon's
    /// system badge. Waiting and Failed default on, Ended stays off, and
    /// Running has no badge channel. Rows that omit this field are off
    /// unless the legacy config migration applies the new defaults.
    #[serde(default)]
    pub badge: bool,
}

impl Default for ActivityChannels {
    fn default() -> Self {
        Self {
            tab: true,
            desktop: true,
            sound: false,
            badge: false,
        }
    }
}

/// The `Running` (Working) row's channels. `tab` defaults on while `desktop`,
/// `sound`, and `badge` default off so legacy configs that only wrote `tab`
/// keep their quiet defaults.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct RunningChannels {
    #[serde(default = "default_true")]
    pub tab: bool,
    #[serde(default)]
    pub desktop: bool,
    #[serde(default)]
    pub sound: bool,
    #[serde(default)]
    pub badge: bool,
}

impl Default for RunningChannels {
    fn default() -> Self {
        Self {
            tab: true,
            desktop: false,
            sound: false,
            badge: false,
        }
    }
}

/// 6-position grid for floating in-app notices over the terminal area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum NotificationPosition {
    TopLeft,
    TopCenter,
    TopRight,
    BottomLeft,
    BottomCenter,
    #[default]
    BottomRight,
}

pub const NOTIFICATION_VOLUME_MIN: f32 = 0.0;
pub const NOTIFICATION_VOLUME_MAX: f32 = 1.0;

fn default_notification_volume() -> f32 {
    1.0
}

/// The notification channel matrix by structured program activity. A field
/// missing from an old config file fills with the row's approved default, so
/// an existing install gains the matrix without losing its other settings.
///
/// `notify_on_command_finish` stays the shared delivery *timing* (never /
/// when unfocused / always) for the desktop and sound channels; these rows
/// decide whether a channel is open at all, and closing one only spares the
/// interruption — the event's history record is already written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ProgramActivity {
    pub running: RunningChannels,
    #[serde(default = "default_activity_waiting")]
    pub waiting: ActivityChannels,
    pub ended: ActivityChannels,
    #[serde(default = "default_activity_failed")]
    pub failed: ActivityChannels,
}

impl Default for ProgramActivity {
    /// A fresh install gets the approved badge defaults even without a
    /// `config.json`: Waiting and Failed badge, Ended does not.
    fn default() -> Self {
        Self {
            running: RunningChannels::default(),
            waiting: default_activity_waiting(),
            ended: ActivityChannels::default(),
            failed: default_activity_failed(),
        }
    }
}

impl ProgramActivity {
    /// The channels configured for one matrix row.
    pub fn channels(&self, activity: ActivityState) -> ActivityChannels {
        match activity {
            ActivityState::Running => ActivityChannels {
                tab: self.running.tab,
                desktop: self.running.desktop,
                sound: self.running.sound,
                badge: self.running.badge,
            },
            ActivityState::Waiting => self.waiting,
            ActivityState::Ended => self.ended,
            ActivityState::Failed => self.failed,
        }
    }
}

/// Desktop delivery toggles for the terminal's own events, held separate
/// from the activity matrix as agreed: an ordinary command result that met
/// the duration threshold and an explicit program notification (OSC 9, 99,
/// 777) are different kinds of event with their own controls. Both honour
/// the shared delivery timing; both default on, the delivery every earlier
/// version performed. Eligible history is unaffected by either flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TerminalNotifications {
    #[serde(default = "default_true")]
    pub command_desktop: bool,
    #[serde(default = "default_true")]
    pub osc_desktop: bool,
}

impl Default for TerminalNotifications {
    fn default() -> Self {
        Self {
            command_desktop: true,
            osc_desktop: true,
        }
    }
}

/// The modifier that makes the mouse wheel resize the font.
///
/// `Platform` is ⌘ on macOS and Ctrl elsewhere, stored rather than the
/// resolved key so one config file can be shared between machines that
/// disagree about which key that is. `None`, the default, leaves the wheel to
/// scrolling.
///
/// Shift is deliberately not offered: shift+wheel is the escape hatch that
/// scrolls the scrollback out from under a mouse-reporting program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseZoomModifier {
    Platform,
    Ctrl,
    Alt,
    /// The wheel never zooms; every scroll goes to the buffer.
    #[default]
    None,
}

/// When closing a tab or a pane asks first (#1021).
///
/// `WhenBusy` is the question lyrel has always asked, and the default: only
/// when something would be cut off — a program still running in the
/// foreground, an agent mid-turn. `Always` also asks about an idle shell, for
/// people who would rather confirm every close than ever lose one; `Never`
/// stops asking about busy panes.
///
/// The warning before dropping a live SSH connection is not governed by this.
/// It is an opt-in of its own, per host or for all of them, so it is still
/// honoured under `Never`: turning this down is not turning that off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfirmClose {
    Never,
    #[default]
    WhenBusy,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BellMode {
    #[default]
    None,
    Visual,
    Audible,
    Both,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShellConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// A launcher the user put in the new-tab menu themselves.
///
/// `shell` names the one command that stands in for the platform default;
/// these are the rest — a distro, a container, a REPL, the same shell against a
/// different profile. They are launched exactly as written, which is why `args`
/// crosses as user-authored: lyrel has no defaults to contribute to a command it
/// did not choose.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct CustomShell {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
}

pub fn default_font_fallbacks() -> Vec<String> {
    let names: &[&str] = if cfg!(target_os = "macos") {
        &[
            "Menlo",
            "Hasklug Nerd Font Mono",
            "Maple Mono NF CN",
            "PingFang SC",
            "Apple Color Emoji",
        ]
    } else if cfg!(target_os = "windows") {
        &[
            "Maple Mono NF CN",
            "Cascadia Mono",
            "Microsoft YaHei",
            "Segoe UI Emoji",
        ]
    } else {
        &[
            "Maple Mono NF CN",
            "DejaVu Sans Mono",
            "Noto Sans CJK SC",
            "Noto Color Emoji",
        ]
    };
    names.iter().map(|n| n.to_string()).collect()
}

pub fn platform_last_resort_fallbacks() -> &'static [&'static str] {
    if cfg!(target_os = "macos") {
        &["PingFang SC", "Apple Color Emoji"]
    } else if cfg!(target_os = "windows") {
        &["Microsoft YaHei", "Segoe UI Emoji"]
    } else {
        &["Noto Sans CJK SC", "Noto Color Emoji"]
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            font_family: "Hack".to_string(),
            font_fallbacks: default_font_fallbacks(),
            font_family_bold: None,
            font_family_italic: None,
            font_features: None,
            font_thicken: true,
            font_size: 15.0,
            line_height: 1.4,
            ui_font_size: default_ui_font_size(),
            ui_font_family: None,
            editor_font_family: None,
            editor_font_size: default_editor_font_size(),
            theme: "light".to_string(),
            theme_preset: "light".to_string(),
            theme_follow_system: false,
            theme_preset_light: "light".to_string(),
            theme_preset_dark: "dark".to_string(),
            theme_legible_palette: true,
            terminal_force_theme_palette: false,
            motion_preference: MotionPreference::System,
            window_opacity: None,
            window_blur: None,
            window_backdrop: WindowBackdrop::default(),
            dim_inactive_panes: true,
            pane_density: PaneDensity::default(),
            pane_header_visibility: PaneHeaderVisibility::default(),
            fill_padding_with_program_colors: false,
            tsp_enabled: true,
            active_pane_edge_highlight: false,
            active_pane_edge_color: None,
            active_pane_edge_opacity: ACTIVE_PANE_EDGE_OPACITY_DEFAULT,
            keybindings: HashMap::new(),
            keybinding_preset: default_preset(),
            prefix: default_prefix(),
            shell: None,
            custom_shells: Vec::new(),
            link_url: true,
            external_link_policy: ExternalLinkPolicy::default(),
            link_file_open: Some(LinkFileOpen::Internal),
            link_file_command: None,
            ssh_loopback_forward: true,
            allow_remote_clipboard_read: false,
            cursor_blink: true,
            scrollback_limit: 10_000,
            new_tab_position: NewTabPosition::AfterCurrent,
            sidebar_width: default_sidebar_width(),
            sidebar_collapsed: false,
            right_panel_visible: false,
            right_panel_width: default_right_panel_width(),
            right_panel_tab: RightPanelTab::Info,
            diff_view: DiffViewMode::Split,
            diff_content_preset: DiffContentPreset::Minimal,
            document_layout: DocumentLayout::default(),
            document_ratio: default_document_ratio(),
            scm_graph_expanded: false,
            scm_changes_tree: false,
            editor_soft_wrap: false,
            editor_git_gutter: true,
            editor_auto_save: false,
            editor_format_on_save: false,
            editor_semantic_tokens: SemanticTokensMode::Combined,
            editor_diff_syntax_highlight: true,
            lsp_local_mode: default_lsp_local_mode(),
            lsp_remote_mode: LspActivationMode::OnDemand,
            lsp_idle_shutdown_secs: default_lsp_idle_shutdown_secs(),
            lsp_servers: BTreeMap::new(),
            lsp_languages: BTreeMap::new(),
            lsp_workspace_opt_in: BTreeMap::new(),
            sidebar_auto_grouping: true,
            notify_on_command_finish: NotifyMode::Unfocused,
            program_activity: ProgramActivity::default(),
            badge_defaults_applied: true,
            terminal_notifications: TerminalNotifications::default(),
            notification_volume: default_notification_volume(),
            notification_position: NotificationPosition::default(),
            animate_blocked_tabs: true,
            check_for_updates: true,
            auto_download_updates: true,
            install_cli_on_path: true,
            gui_language: default_gui_language(),
            notify_threshold_secs: default_notify_threshold_secs(),
            restore_session: true,
            disk_history: true,
            confirm_close: ConfirmClose::WhenBusy,
            show_tray_icon: true,
            toolbar: ToolbarVisibility::default(),
            monitor_gpu_by_host: BTreeMap::new(),
            bell: BellMode::None,
            prompt_editor: true,
            tab_completion: true,
            history_search: true,
            cursor_style: CursorStyle::Block,
            prompt_cursor_style: PromptCursorStyle::Follow,
            terminal_force_cursor_style: false,
            terminal_anchor: TerminalAnchor::Top,
            macos_option_as_alt: false,
            picker_ctrl_jk_navigation: false,
            mouse_hide_while_typing: true,
            focus_follows_mouse: false,
            mouse_scroll_multiplier: 1.0,
            smooth_scroll: true,
            mouse_reporting: true,
            mouse_zoom_modifier: MouseZoomModifier::default(),
            clipboard_trim_trailing_spaces: false,
            copy_on_select: false,
            http_proxy: None,
            smart_select: true,
            word_separators: default_word_separators(),
            startup_mode: StartupMode::Normal,
            remember_window_size: true,
            working_directory: WorkingDirectory::default(),
            env: HashMap::new(),
            ssh_profiles: Vec::new(),
            verify_host_keys: true,
            ssh_warn_on_close: false,
            ssh_agent_status_authorized: false,
            ssh_profile_frecency: HashMap::new(),
            shell_frecency: HashMap::new(),
            command_frecency: HashMap::new(),
            agent_commands: HashMap::new(),
            agent_launch: HashMap::new(),
            agent_frecency: HashMap::new(),
            worktree_setup_trust: HashMap::new(),
            hidden_agent_sessions: BTreeSet::new(),
            restore_agent_sessions: true,
            per_pane_history: false,
            quarantined: false,
            servers_unreadable: false,
        }
    }
}

/// How the file behind a [`Config::load_with_outcome`] went — the answer a
/// hot-reload watcher needs before it swaps a running app onto the result,
/// because "no file yet" and "a broken file" must not do the same thing
/// (#537).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadOutcome {
    /// The file parsed (after the usual field-level leniency).
    Parsed,
    /// There is no file (or no config dir yet): the defaults simply are the
    /// config, and saving them is fine.
    Absent,
    /// The file existed but did not parse. A copy was kept beside it, and the
    /// returned config is the defaults with writes suppressed — saving over
    /// the broken file would make one typo permanent.
    Quarantined,
    /// The file is there but could not be read at all. Writes are suppressed
    /// the same way, but nothing was parked beside it: there was nothing
    /// readable to copy. Distinct from [`LoadOutcome::Quarantined`] because
    /// telling the user to look in `config.json.corrupt` for contents that
    /// were never written there sends them after a file that is not there.
    Unreadable,
}

impl LoadOutcome {
    /// Whether the file is standing between the user and their settings: the
    /// values handed back are defaults with writes suppressed, not anything
    /// the user wrote.
    pub fn failed(self) -> bool {
        matches!(self, Self::Quarantined | Self::Unreadable)
    }
}

/// 只移除已退役的导航选项，不用 Config 重新序列化用户配置。
fn migrate_left_navigation(path: &Path, text: String) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(strip_bom(&text)) else {
        return text;
    };
    let Some(object) = value.as_object_mut() else {
        return text;
    };
    let removed_layout = object.remove("tab_bar_position").is_some();
    let removed_hover = object.remove("auto_hide_titlebar_buttons").is_some();
    if !removed_layout && !removed_hover {
        return text;
    }
    match serde_json::to_string_pretty(&value)
        .map_err(std::io::Error::other)
        .and_then(|updated| {
            write_atomic(path, updated.as_bytes())?;
            Ok(updated)
        }) {
        Ok(updated) => updated,
        Err(error) => {
            log::warn!(
                "could not migrate retired navigation settings at {}: {error}",
                path.display()
            );
            text
        }
    }
}

impl Config {
    pub fn load() -> Self {
        Self::load_with_outcome().0
    }

    /// [`Config::load`] with the verdict the file earned. Most callers want
    /// the values either way and use `load`; the watcher that swaps a running
    /// app onto the result needs the outcome to keep a broken file from
    /// evicting the settings the app is running on.
    pub fn load_with_outcome() -> (Self, LoadOutcome) {
        match Self::path() {
            Some(path) => Self::load_from(&path),
            None => (Config::default(), LoadOutcome::Absent),
        }
    }

    /// [`Config::load_with_outcome`] for the `config.json` at `path`, with the
    /// saved hosts read from the [`SERVERS_FILE`] beside it.
    ///
    /// A `config.json` from before the split still holds the hosts itself.
    /// When there is no [`SERVERS_FILE`] yet they are moved into one, once:
    /// the new file is written first and `config.json` rewritten without them
    /// only after that has landed, so a failure anywhere leaves them where
    /// they were. When both files are there the new one wins and the copy in
    /// `config.json` is not read — it is what an older lyrel wrote after the
    /// move, or a synced file brought in, and it falls out of `config.json`
    /// at its next save.
    pub(crate) fn load_from(path: &Path) -> (Self, LoadOutcome) {
        let (mut cfg, outcome, text) = Self::load_config_file(path);
        let servers = path.with_file_name(SERVERS_FILE);
        let found = cfg.load_servers(&servers);
        if !found
            && let Some(text) = text
            && has_legacy_server_keys(&text)
        {
            cfg.move_servers_out(&text, path, &servers);
        }
        (cfg, outcome)
    }

    /// `config.json` alone, with the text it parsed from.
    fn load_config_file(path: &Path) -> (Self, LoadOutcome, Option<String>) {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (Config::default(), LoadOutcome::Absent, None);
            }
            Err(e) => {
                // Unreadable is not unparseable, but the rule is the same:
                // what cannot be read must not be overwritten. There may be
                // nothing readable to keep a copy of, so nothing is parked —
                // the file itself is still where the user left it.
                log::warn!(
                    "failed to read config at {}: {e}; using defaults, writes suppressed",
                    path.display()
                );
                let cfg = Config {
                    quarantined: true,
                    ..Default::default()
                };
                return (cfg, LoadOutcome::Unreadable, None);
            }
        };
        match serde_json::from_str::<Config>(strip_bom(&text)) {
            Ok(mut cfg) => {
                apply_legacy_editor_lsp_migration(&mut cfg, strip_bom(&text));
                cfg.sanitize();
                let text = migrate_left_navigation(path, text);
                (cfg, LoadOutcome::Parsed, Some(text))
            }
            Err(e) => {
                // The next `save` overwrites this file wholesale, so handing
                // back defaults with no trace quietly discards whatever the
                // file held the moment anything — a dragged sidebar divider —
                // writes. Park a copy first, the way `WindowViews::load`
                // does, and mark the stand-in so `save` refuses to run for it.
                log::warn!(
                    "failed to parse config at {}: {e}; keeping it aside and using defaults",
                    path.display()
                );
                quarantine(path);
                let cfg = Config {
                    quarantined: true,
                    ..Default::default()
                };
                (cfg, LoadOutcome::Quarantined, None)
            }
        }
    }

    /// Takes the hosts from the [`SERVERS_FILE`] at `path`, if there is one.
    /// Returns whether there was — a file that is there but broken counts, so
    /// that nothing is moved over the top of it.
    fn load_servers(&mut self, path: &Path) -> bool {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(e) => {
                log::warn!(
                    "failed to read {}: {e}; saved SSH hosts unavailable, writes suppressed",
                    path.display()
                );
                self.servers_unreadable = true;
                return true;
            }
        };
        match serde_json::from_str::<ServersFile>(strip_bom(&text)) {
            Ok(servers) => {
                self.ssh_profiles = servers.ssh_profiles;
                self.ssh_profile_frecency = servers.ssh_profile_frecency;
            }
            Err(e) => {
                log::warn!(
                    "failed to parse {}: {e}; keeping it aside, writes suppressed",
                    path.display()
                );
                quarantine(path);
                self.servers_unreadable = true;
            }
        }
        true
    }

    /// The one-time move of the hosts out of `config.json` (#911). New file
    /// first: until it has landed, `config.json` is the only copy.
    ///
    /// `config.json` is then rewritten from its own `text` with just those
    /// two keys taken out, not from `self` the way a save writes it. Nobody
    /// asked for this write, so it should change nothing else: a hand-kept
    /// file stays the handful of keys it was rather than growing every
    /// default, and a key this build does not know — one a newer lyrel on a
    /// synced machine wrote — survives.
    fn move_servers_out(&self, text: &str, config: &Path, servers: &Path) {
        if let Err(e) = self.write_servers(servers) {
            log::warn!(
                "could not move SSH hosts to {}: {e}; leaving them in config.json",
                servers.display()
            );
            return;
        }
        let rewrite = || -> std::io::Result<()> {
            let mut value: serde_json::Value =
                serde_json::from_str(strip_bom(text)).map_err(std::io::Error::other)?;
            if let Some(object) = value.as_object_mut() {
                object.remove("ssh_profiles");
                object.remove("ssh_profile_frecency");
            }
            let text = serde_json::to_string_pretty(&value).map_err(std::io::Error::other)?;
            write_atomic(config, text.as_bytes())
        };
        match rewrite() {
            Ok(()) => log::info!("moved SSH hosts from config.json to {}", servers.display()),
            Err(e) => log::warn!(
                "moved SSH hosts to {}, but could not rewrite config.json: {e}",
                servers.display()
            ),
        }
    }

    /// What a clicked file link should open in, with the pre-setting default
    /// filled in for a `Config` that never went through [`Self::sanitize`].
    pub fn file_open_mode(&self) -> LinkFileOpen {
        self.link_file_open.unwrap_or_default()
    }

    /// Backwards-compatibility helper for callers that still check a single
    /// local LSP boolean until #460 replaces the full LSP engine.
    pub fn editor_lsp_enabled(&self) -> bool {
        self.lsp_local_mode != LspActivationMode::Off
    }

    /// Look up the persisted per-workspace LSP opt-in state for a normalized
    /// `(host_key, workspace_root)` pair.
    pub fn lsp_workspace_opted_in(&self, host_key: &str, workspace_root: &str) -> Option<bool> {
        let key = lsp_workspace_key(host_key, workspace_root);
        self.lsp_workspace_opt_in.get(&key).copied()
    }

    /// Persist a per-workspace LSP opt-in decision for a normalized
    /// `(host_key, workspace_root)` pair.
    pub fn set_lsp_workspace_opt_in(
        &mut self,
        host_key: &str,
        workspace_root: &str,
        enabled: bool,
    ) {
        let key = lsp_workspace_key(host_key, workspace_root);
        self.lsp_workspace_opt_in.insert(key, enabled);
    }

    /// Resolved path of the global `config.json` file.
    pub fn config_file_path() -> Option<PathBuf> {
        Self::path()
    }

    fn sanitize(&mut self) {
        if !self.font_size.is_finite() || self.font_size <= 0.0 {
            self.font_size = Config::default().font_size;
        }
        self.font_size = self.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        if !self.line_height.is_finite() || self.line_height <= 0.0 {
            self.line_height = Config::default().line_height;
        }
        self.line_height = self.line_height.clamp(LINE_HEIGHT_MIN, LINE_HEIGHT_MAX);
        if !self.ui_font_size.is_finite() || self.ui_font_size <= 0.0 {
            self.ui_font_size = default_ui_font_size();
        }
        // The whole chrome is a multiple of this, so a wild value does not
        // shrink one label — it makes the window unusable. Keep the range to
        // sizes the layout still holds together at.
        self.ui_font_size = self.ui_font_size.clamp(UI_FONT_SIZE_MIN, UI_FONT_SIZE_MAX);
        if let Some(family) = &self.ui_font_family
            && family.trim().is_empty()
        {
            self.ui_font_family = None;
        }
        if let Some(family) = &self.editor_font_family
            && family.trim().is_empty()
        {
            self.editor_font_family = None;
        }
        if !self.editor_font_size.is_finite() || self.editor_font_size <= 0.0 {
            self.editor_font_size = default_editor_font_size();
        }
        self.editor_font_size = self
            .editor_font_size
            .clamp(EDITOR_FONT_SIZE_MIN, EDITOR_FONT_SIZE_MAX);
        self.scrollback_limit = self.scrollback_limit.clamp(100, MAX_SCROLLBACK);
        if !self.mouse_scroll_multiplier.is_finite() || self.mouse_scroll_multiplier <= 0.0 {
            self.mouse_scroll_multiplier = Config::default().mouse_scroll_multiplier;
        }
        self.mouse_scroll_multiplier = self.mouse_scroll_multiplier.clamp(0.1, 10.0);
        self.notify_threshold_secs = self.notify_threshold_secs.clamp(1, 3600);
        self.window_opacity = self
            .window_opacity
            .filter(|o| o.is_finite())
            .map(|o| o.clamp(0.2, 1.0));
        self.active_pane_edge_color = self
            .active_pane_edge_color
            .as_deref()
            .and_then(normalize_hex_color);
        if !self.active_pane_edge_opacity.is_finite() {
            self.active_pane_edge_opacity = ACTIVE_PANE_EDGE_OPACITY_DEFAULT;
        }
        self.active_pane_edge_opacity = self
            .active_pane_edge_opacity
            .clamp(ACTIVE_PANE_EDGE_OPACITY_MIN, ACTIVE_PANE_EDGE_OPACITY_MAX);
        if !self.sidebar_width.is_finite() || self.sidebar_width <= 0.0 {
            self.sidebar_width = default_sidebar_width();
        }
        self.sidebar_width = self.sidebar_width.clamp(100.0, 2000.0);
        if !self.right_panel_width.is_finite() || self.right_panel_width <= 0.0 {
            self.right_panel_width = default_right_panel_width();
        }
        self.right_panel_width = self.right_panel_width.clamp(100.0, 2000.0);
        if !self.document_ratio.is_finite() || self.document_ratio <= 0.0 {
            self.document_ratio = default_document_ratio();
        }
        self.document_ratio = self
            .document_ratio
            .clamp(DOCUMENT_RATIO_MIN, DOCUMENT_RATIO_MAX);
        if let Some(command) = &self.link_file_command
            && command.trim().is_empty()
        {
            self.link_file_command = None;
        }
        // The system-badge column arrived after the activity matrix had
        // already saved `badge: false` for every row. Before the column
        // existed no user could have chosen that value, so a config without
        // the marker gets the approved Waiting/Failed defaults once. A later
        // explicit off carries the marker and is preserved.
        if !self.badge_defaults_applied {
            self.program_activity.waiting.badge = true;
            self.program_activity.failed.badge = true;
            self.badge_defaults_applied = true;
        }
        if !self.notification_volume.is_finite() {
            self.notification_volume = default_notification_volume();
        } else {
            self.notification_volume = self
                .notification_volume
                .clamp(NOTIFICATION_VOLUME_MIN, NOTIFICATION_VOLUME_MAX);
        }
        // Absent means a config written before file links could open in the
        // built-in editor. Anyone who had already pointed `link_file_command`
        // at their own editor asked for that and keeps it; everyone else, who
        // was silently getting the OS file association, gets the editor. A
        // fresh `link_file_open` in a `Default` config would have taken the
        // first group's editor away on upgrade.
        self.link_file_open
            .get_or_insert(match self.link_file_command {
                Some(_) => LinkFileOpen::Command,
                None => LinkFileOpen::Internal,
            });
        // Normalise here so every reader can take the field as-is instead of
        // repeating a trim-and-drop-if-blank dance.
        self.http_proxy = self
            .http_proxy
            .take()
            .map(|proxy| proxy.trim().to_string())
            .filter(|proxy| !proxy.is_empty());
        let language = normalize_gui_language(&self.gui_language);
        if language != self.gui_language {
            self.gui_language = language.to_string();
        }
        self.lsp_idle_shutdown_secs = self
            .lsp_idle_shutdown_secs
            .filter(|&secs| secs > 0)
            .map(|secs| secs.clamp(5, 3600));
        for server in self.lsp_servers.values_mut() {
            server.command = server
                .command
                .take()
                .map(|c| c.trim().to_string())
                .filter(|c| !c.is_empty());
            server.languages.retain(|lang| !lang.trim().is_empty());
            for lang in &mut server.languages {
                let trimmed = lang.trim().to_ascii_lowercase();
                if *lang != trimmed {
                    *lang = trimmed;
                }
            }
            server.local.normalize();
            server.remote.normalize();
            for ov in server.hosts.values_mut() {
                ov.normalize();
            }
            server
                .hosts
                .retain(|k, ov| !k.trim().is_empty() && !ov.is_empty());
        }
        for lang_cfg in self.lsp_languages.values_mut() {
            lang_cfg.primary = lang_cfg
                .primary
                .take()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            lang_cfg.formatter = lang_cfg
                .formatter
                .take()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            lang_cfg.additional.retain(|s| !s.trim().is_empty());
        }
    }

    pub fn save(&self) {
        if let Err(error) = self.try_save() {
            log::warn!("failed to save config: {error}");
        }
    }

    /// Persist without hiding a failure from an interactive settings editor.
    pub fn try_save(&self) -> std::io::Result<()> {
        let path = Self::path()
            .ok_or_else(|| std::io::Error::other("configuration directory is unavailable"))?;
        self.try_save_to(&path)
    }

    /// [`Config::try_save`] for the `config.json` at `path`, and the
    /// [`SERVERS_FILE`] beside it.
    pub(crate) fn try_save_to(&self, path: &Path) -> std::io::Result<()> {
        if self.quarantined {
            return Err(std::io::Error::other(
                "the existing configuration could not be read; repair it before saving",
            ));
        }
        if self.servers_unreadable {
            return Err(std::io::Error::other(format!(
                "{SERVERS_FILE} could not be read; repair it before saving"
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Hosts first, for the same reason the move out of `config.json`
        // writes them first: a `config.json` that lands without them while
        // their own file failed to would have dropped them.
        self.write_servers(&path.with_file_name(SERVERS_FILE))?;
        self.write_config(path)
    }

    fn write_config(&self, path: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        write_atomic(path, text.as_bytes())
    }

    /// Writes the hosts to their own file — unless it already says exactly
    /// this, which is nearly every save: a dragged divider has nothing to do
    /// with the hosts, and rewriting the file anyway would wake the watcher a
    /// second time. No hosts and no file stays no file.
    fn write_servers(&self, path: &Path) -> std::io::Result<()> {
        let on_disk = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str::<ServersFile>(strip_bom(&text)).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(ServersFile::default()),
            Err(_) => None,
        };
        if on_disk.as_ref().is_some_and(|held| {
            held.ssh_profiles == self.ssh_profiles
                && held.ssh_profile_frecency == self.ssh_profile_frecency
        }) {
            return Ok(());
        }
        let text = serde_json::to_string_pretty(&ServersFileRef {
            ssh_profiles: &self.ssh_profiles,
            ssh_profile_frecency: &self.ssh_profile_frecency,
        })
        .map_err(std::io::Error::other)?;
        // Host names, users and key paths: nobody else's business.
        write_atomic_private(path, text.as_bytes())
    }

    fn path() -> Option<PathBuf> {
        config_path("config.json")
    }
}

static CONFIG_DIR_OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

pub fn set_config_dir(dir: PathBuf) {
    let _ = CONFIG_DIR_OVERRIDE.set(dir);
}

fn config_dir() -> Option<PathBuf> {
    resolve_config_dir(
        CONFIG_DIR_OVERRIDE.get().cloned(),
        env_config_dir(),
        portable_config_dir(),
        default_config_dir,
    )
}

/// Where the config directory comes from, first match wins: `--config-dir`,
/// then `$LYREL_CONFIG_DIR`, then a portable install's own data folder, then
/// the platform default. Explicit beats implicit, so a portable copy can still
/// be pointed somewhere else for one launch or one session.
///
/// `default` is a closure because the answer rarely gets that far and the
/// default reads the environment again.
fn resolve_config_dir(
    flag: Option<PathBuf>,
    env: Option<PathBuf>,
    portable: Option<PathBuf>,
    default: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    flag.or(env).or(portable).or_else(default)
}

fn env_config_dir() -> Option<PathBuf> {
    std::env::var_os("LYREL_CONFIG_DIR")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
}

/// The marker the Windows portable ZIP ships beside its executables. This is
/// the single definition of the name: `lyrel-updater` re-exports it from its
/// layout contract rather than redefining it (an updater -> protocol edge is
/// fine; the reverse would be cyclic). The updater reads it as "this is a
/// portable install" (see `update.rs`); here it is half of the opt-in to
/// keeping data beside the executables too.
pub const PORTABLE_MARKER: &str = ".lyrel-portable";

/// The folder, beside the executables, a portable install keeps its whole
/// config directory in — `config.json`, sessions, scrollback, history, the
/// daemon's socket and lock.
///
/// Never one of the updater's managed roots: those are moved aside and
/// replaced on every update, and this is the one thing in the install
/// directory that must survive one.
pub const PORTABLE_DATA_DIR: &str = "data";

/// `<exe dir>\data`, when the running executable is a portable install that
/// opted in to keeping its data there. Windows only; `None` everywhere else.
///
/// Resolved once per process: the executable does not move, and a folder
/// created while lyrel runs must not move the config directory under a live
/// daemon.
fn portable_config_dir() -> Option<PathBuf> {
    // `cfg!` rather than `#[cfg]`, so every platform's build type-checks it.
    if !cfg!(windows) {
        return None;
    }
    static PORTABLE: OnceLock<Option<PathBuf>> = OnceLock::new();
    PORTABLE
        .get_or_init(|| {
            let exe = std::env::current_exe().ok()?;
            portable_data_dir(exe.parent()?)
        })
        .clone()
}

/// The portable data folder for executables in `exe_dir`, if both the marker
/// and the folder are there.
///
/// The folder has to exist rather than being created on demand, because the
/// marker alone says nothing new: every portable ZIP has shipped it since the
/// in-app updater arrived, as the updater's cue. Keying on the marker by
/// itself would move every existing portable user onto an empty directory at
/// their next update — their settings and sessions still sitting in
/// `%APPDATA%\lyrel`, looking lost. Creating `data` is the explicit opt-in, as
/// the `.portable` file is for Windows Terminal. The ZIP cannot ship the folder
/// either: the updater rejects package entries outside its managed roots, and
/// anything inside them is replaced on update.
pub fn portable_data_dir(exe_dir: &Path) -> Option<PathBuf> {
    let data = exe_dir.join(PORTABLE_DATA_DIR);
    (exe_dir.join(PORTABLE_MARKER).is_file() && data.is_dir()).then_some(data)
}

/// The config directory this machine resolves to when no single invocation
/// redirects it — `$LYREL_CONFIG_DIR` where the box names one, the default under
/// `$HOME` otherwise.
///
/// [`config_dir`] with the `--config-dir` override left off, which is the
/// question "is this the machine's lyrel or a second one somebody pointed
/// elsewhere" (see `machine::adopt_legacy_data_dir`). It cannot be answered by
/// whether the override is set: `daemon::spawn` passes `--config-dir` to every
/// daemon it starts, the ordinary install's included.
///
/// A portable install's data folder is deliberately not part of it: that copy
/// is a second lyrel beside whatever the machine has installed, and must not
/// inherit the installed one's legacy tree.
pub fn machine_config_dir() -> Option<PathBuf> {
    env_config_dir().or_else(default_config_dir)
}

#[cfg(not(windows))]
pub fn default_config_dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(PathBuf::from(home).join(".config/lyrel"))
}

#[cfg(windows)]
pub fn default_config_dir() -> Option<PathBuf> {
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(appdata).join("lyrel"));
    }
    let profile = std::env::var_os("USERPROFILE").filter(|d| !d.is_empty())?;
    Some(PathBuf::from(profile).join(".config").join("lyrel"))
}

pub fn config_path(file: &str) -> Option<PathBuf> {
    Some(config_dir()?.join(file))
}

pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

/// Sets a corrupt state file aside (copied, the original left in place) so the
/// caller can fall back to defaults without silently destroying what was there.
pub fn quarantine(path: &std::path::Path) {
    // A broken file is read again and again — `Config::load` alone runs on
    // every pane spawn and every palette command — so this is reached over
    // and over for the same contents. A sibling already holding those bytes
    // *is* the copy this call would make; without the check, opening a
    // couple of tabs on a broken config.json fills the config directory with
    // eight identical `.corrupt` files and then overwrites the first one.
    if let Ok(bytes) = std::fs::read(path)
        && already_kept(path, &bytes)
    {
        return;
    }
    let aside = quarantine_path(path);
    match std::fs::copy(path, &aside) {
        Ok(_) => log::warn!("the previous contents were kept at {}", aside.display()),
        Err(e) => log::warn!("could not keep a copy at {}: {e}", aside.display()),
    }
}

/// Whether an earlier quarantine of `path` already holds exactly `bytes`.
fn already_kept(path: &std::path::Path, bytes: &[u8]) -> bool {
    quarantine_candidates(path).any(|kept| std::fs::read(&kept).is_ok_and(|held| held == bytes))
}

/// Like [`quarantine`], but moves the file out of the way — for files that
/// cannot even be read, where copying would fail too.
pub fn quarantine_by_rename(path: &std::path::Path) {
    let aside = quarantine_path(path);
    match std::fs::rename(path, &aside) {
        Ok(()) => log::warn!("the previous contents were moved to {}", aside.display()),
        Err(e) => log::warn!("could not move the file to {}: {e}", aside.display()),
    }
}

/// Every name a quarantined copy of `path` may go under, oldest first.
fn quarantine_candidates(path: &std::path::Path) -> impl Iterator<Item = PathBuf> + use<'_> {
    const MAX_QUARANTINED: u32 = 8;

    std::iter::once(path.with_extension("json.corrupt"))
        .chain((1..MAX_QUARANTINED).map(|n| path.with_extension(format!("json.corrupt.{n}"))))
}

fn quarantine_path(path: &std::path::Path) -> PathBuf {
    let mut candidates = quarantine_candidates(path);
    let base = candidates.next().expect("the base name is always offered");
    if !base.exists() {
        return base;
    }
    candidates
        .find(|candidate| !candidate.exists())
        .unwrap_or(base)
}

pub fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_mode(path, bytes, false)
}

pub fn write_atomic_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_mode(path, bytes, true)
}

fn write_atomic_mode(path: &std::path::Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    use std::io::Write as _;
    // Renaming over a symlink replaces the link itself, so a config.json
    // symlinked into a dotfiles repo would silently turn into a plain file and
    // stop syncing. Write next to (and rename over) the file it points at.
    let resolved = resolve_symlinks(path);
    let path = resolved.as_path();
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let tmp = dir.join(format!(
        ".{}.tmp.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("out"),
        std::process::id()
    ));
    {
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt as _;
            open.mode(0o600);
        }
        #[cfg(not(unix))]
        let _ = private;
        let mut f = open.open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        let _ = f.sync_all();
    }
    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Follows `path` through any chain of symlinks to the file it finally names,
/// which need not exist yet. Gives up after a bounded number of hops, so a
/// symlink loop falls back to writing over the last link reached.
fn resolve_symlinks(path: &std::path::Path) -> PathBuf {
    const MAX_HOPS: usize = 40;

    let mut resolved = path.to_path_buf();
    for _ in 0..MAX_HOPS {
        let Ok(target) = std::fs::read_link(&resolved) else {
            break;
        };
        resolved = match resolved.parent() {
            Some(parent) => parent.join(target),
            None => target,
        };
    }
    resolved
}

pub fn config_dir_path() -> Option<PathBuf> {
    config_dir()
}

pub fn shell_command() -> Option<(String, Vec<String>)> {
    Config::load().shell.map(|s| (s.program, s.args))
}

pub fn working_directory_base() -> Option<PathBuf> {
    let wd = Config::load().working_directory;
    let home = || std::env::var_os("HOME").map(PathBuf::from);
    match wd.strategy {
        WdStrategy::Inherit => None,
        WdStrategy::Home => home(),
        WdStrategy::Custom => {
            let p = wd.path.trim();
            if p.is_empty() {
                home()
            } else {
                Some(PathBuf::from(p))
            }
        }
    }
}

pub fn extra_env() -> HashMap<String, String> {
    Config::load().env
}

/// Waiting (blocked, needs the reader) badges on by default.
fn default_activity_waiting() -> ActivityChannels {
    ActivityChannels {
        badge: true,
        ..ActivityChannels::default()
    }
}

/// Failed (errored result) badges on by default; ended stays off.
fn default_activity_failed() -> ActivityChannels {
    ActivityChannels {
        badge: true,
        ..ActivityChannels::default()
    }
}

/// Every wrapper name the daemon should read as an agent: `agent_commands`,
/// plus the programs `agent_launch` entries run (see
/// [`crate::core::cli_agent::launch_aliases`]). An explicit `agent_commands`
/// entry wins over an implied one.
///
/// Read again whenever `config.json` changes rather than once per process: the
/// daemon outlives any number of edits, and a launch override added while it
/// runs has to be recognised by the very next launch that uses it.
pub fn agent_detection_aliases() -> std::sync::Arc<HashMap<String, String>> {
    type Stamp = Option<(std::time::SystemTime, u64)>;
    static CACHE: std::sync::Mutex<Option<(Stamp, std::sync::Arc<HashMap<String, String>>)>> =
        std::sync::Mutex::new(None);
    let stamp: Stamp = Config::path()
        .and_then(|p| std::fs::metadata(p).ok())
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((seen, aliases)) = cache.as_ref()
        && *seen == stamp
    {
        return aliases.clone();
    }
    let cfg = Config::load();
    let aliases = std::sync::Arc::new(detection_aliases(&cfg.agent_commands, &cfg.agent_launch));
    *cache = Some((stamp, aliases.clone()));
    aliases
}

/// [`agent_detection_aliases`] over the two maps it reads, for a caller that
/// already holds them.
pub fn detection_aliases(
    commands: &HashMap<String, String>,
    launch: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut aliases = crate::core::cli_agent::launch_aliases(launch);
    for (name, slug) in commands {
        if let Some(agent) = crate::core::cli_agent::CLIAgent::from_slug(slug) {
            aliases.insert(name.to_ascii_lowercase(), agent.slug().to_string());
        }
    }
    aliases
}

fn default_preset() -> String {
    "default".to_string()
}

fn default_true() -> bool {
    true
}

fn default_gui_language() -> String {
    "system".to_string()
}

fn default_word_separators() -> String {
    ",│`|:\"' ()[]{}<>\t".to_string()
}

/// Migrate legacy `"editor_lsp": bool` from pre-#458 configs without
/// overwriting explicit `lsp_local_mode` / `lsp_remote_mode` values.
fn apply_legacy_editor_lsp_migration(cfg: &mut Config, raw_json: &str) {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(raw_json)
    else {
        return;
    };
    let Some(legacy) = map.get("editor_lsp").and_then(serde_json::Value::as_bool) else {
        return;
    };
    if !legacy {
        if !map.contains_key("lsp_local_mode") {
            cfg.lsp_local_mode = LspActivationMode::Off;
        }
        if !map.contains_key("lsp_remote_mode") {
            cfg.lsp_remote_mode = LspActivationMode::Off;
        }
    }
}

fn default_lsp_local_mode() -> LspActivationMode {
    LspActivationMode::Auto
}

fn de_lsp_local_mode<'de, D>(deserializer: D) -> Result<LspActivationMode, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(LspActivationMode::deserialize(&value).unwrap_or_else(|e| {
        log::warn!("ignoring invalid config value {value}: {e}; using default");
        default_lsp_local_mode()
    }))
}

fn default_lsp_idle_shutdown_secs() -> Option<u64> {
    Some(60)
}

fn default_notify_threshold_secs() -> u64 {
    10
}

fn default_prefix() -> String {
    "ctrl-b".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RightPanelTab {
    #[default]
    Info,
    /// The source control panel. Renamed from `Changes` in place rather than
    /// added alongside it: `rename` works in both directions, so a config
    /// written by this version still says `"changes"` and an older build reads
    /// it back unchanged.
    #[serde(rename = "changes", alias = "scm", alias = "git")]
    Scm,
    Files,
    /// Project-wide content search. Added as a tab of its own, which costs a
    /// rolled-back build one thing: it does not know `"search"`, falls through
    /// `de_lenient` to `Info`, and opens there. Nothing else is lost.
    Search,
    /// The bound GitHub repository's issues and pull requests. Same rollback
    /// cost as `Search`.
    #[serde(rename = "github")]
    GitHub,
    /// Saved agent conversations scoped to the context pane's directory.
    /// Same rollback cost as `Search`: a build without it does not know
    /// `"sessions"`, falls through `de_lenient` to `Info`, and opens there.
    Sessions,
    /// Activity Monitor — the context pane's process tree, moved out of Info
    /// (#371) so Info keeps Session and Ports. Same rollback cost as
    /// `Search`: a build without it folds the stored choice back to `Info`.
    #[serde(rename = "monitor")]
    Monitor,
    /// The Browser tool — the workspace's web pages under one strip tab: the
    /// strip shows the single Browser tab, the pages live in the tool's own
    /// list (#382). Same rollback cost as `Search`: a build without it does
    /// not know `"browser"`, falls through `de_lenient` to `Info`, and opens
    /// there. Nothing else is lost — a newer build keeps the pages in the
    /// workspace's layout record regardless.
    #[serde(rename = "browser")]
    Browser,
}

/// What opens when a file link in the grid is clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkFileOpen {
    /// lyrel's own editor. The default, and the only one of the three that can
    /// honour a `:line:column` suffix or open a file on a remote host.
    #[default]
    Internal,
    /// Whatever the OS has the file associated with.
    System,
    /// [`Config::link_file_command`], for people who want their own editor.
    Command,
}

/// How links with custom URL schemes (non-`http`/`https` links that launch
/// external applications, such as `vscode://`, `slack://`, `mailto:`) are
/// handled (#566).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalLinkPolicy {
    /// Ask the user before handing a custom protocol URL to the OS.
    #[default]
    AskFirst,
    /// Open custom protocol URLs without prompting.
    Always,
    /// Never launch external applications from custom protocol URLs.
    Never,
}

/// How the diff overlay lays a file out. Side-by-side is the default because
/// that is what everyone already sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffViewMode {
    #[default]
    Split,
    Unified,
    /// Structural view: moves, modifications, additions and deletions by
    /// content, with original-side positions. A build without it folds an
    /// unknown `"content"` back to the default through `de_lenient`, and the
    /// view falls back to the line layout with an explanation when a file
    /// cannot be compared structurally.
    Content,
}

/// The saved painting preference for Content-Aware Diff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffContentPreset {
    #[default]
    Minimal,
    Full,
}

/// The detail panel's resting width: the v4 design's 280px column, which is
/// what its insets (12px lists, 20px text) and the tab row were drawn against.
fn default_right_panel_width() -> f32 {
    280.
}

/// Where the code / diff surface is drawn.
///
/// It used to be one thing — a full-workspace overlay — so there was nothing to
/// name. Docking it beside the terminal is the default now: opening a file to
/// read it while an agent talks underneath was the reason the built-in editor
/// exists, and an overlay covers the agent. `Fill` is that overlay, kept for
/// anyone who wants the whole window for the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentLayout {
    #[default]
    Dock,
    Fill,
}

fn default_document_ratio() -> f32 {
    0.5
}

/// The band `document_ratio` is held to — in the file *and* at the divider.
///
/// One shared pair rather than two, for the reason `FONT_SIZE_MIN` and its
/// stepper are one pair (#550): a GUI that clamps somewhere the file does not
/// writes a value `sanitize` then moves, and the user finds the thing they
/// dropped somewhere else on the next launch. The divider clamps in *pixels*
/// against the terminal's floor as well, which is the tighter limit on a narrow
/// window; on a wide one this band is, and both ends of it have to be reachable
/// and keepable.
pub const DOCUMENT_RATIO_MIN: f32 = 0.2;
pub const DOCUMENT_RATIO_MAX: f32 = 0.8;

/// The named shares of the terminal column a document column can be snapped to,
/// in the order the segmented control and the divider's double-click cycle use.
pub const DOCUMENT_RATIO_THIRD: f32 = 1. / 3.;
pub const DOCUMENT_RATIO_HALF: f32 = 0.5;
pub const DOCUMENT_RATIO_TWO_THIRDS: f32 = 2. / 3.;
pub const DOCUMENT_RATIO_STOPS: [f32; 3] = [
    DOCUMENT_RATIO_THIRD,
    DOCUMENT_RATIO_HALF,
    DOCUMENT_RATIO_TWO_THIRDS,
];

/// The rem the chrome has always been laid out against — gpui's own default,
/// which is what `text_sm()` and `text_xs()` resolve 14px and 12px from. Left
/// alone, the interface looks exactly as it did before the size was settable.
pub const UI_FONT_SIZE_DEFAULT: f32 = 16.0;
pub const UI_FONT_SIZE_MIN: f32 = 12.0;
pub const UI_FONT_SIZE_MAX: f32 = 24.0;

/// Default and clamped bounds for code/document editors (`Theme::mono_font_size`
/// starts at 13px, so existing configs render identically until changed).
pub const EDITOR_FONT_SIZE_DEFAULT: f32 = 13.0;
pub const EDITOR_FONT_SIZE_MIN: f32 = 8.0;
pub const EDITOR_FONT_SIZE_MAX: f32 = 36.0;

/// The terminal's font-size and line-height bounds, shared by `sanitize` and
/// the GUI's steppers. The GUI used to keep its own, narrower pair (6–48,
/// 1.0–2.0), so a value inside the config range but outside the GUI's got
/// pushed the *wrong way* by a single step — `font_size: 50` shrank to 48 on
/// "+" — and written back to the file, permanently (#550). One range, defined
/// where the value is validated, is the `ui_font_size` precedent.
pub const FONT_SIZE_MIN: f32 = 4.0;
pub const FONT_SIZE_MAX: f32 = 256.0;
pub const LINE_HEIGHT_MIN: f32 = 0.5;
pub const LINE_HEIGHT_MAX: f32 = 4.0;

fn default_ui_font_size() -> f32 {
    UI_FONT_SIZE_DEFAULT
}

fn default_editor_font_size() -> f32 {
    EDITOR_FONT_SIZE_DEFAULT
}

fn default_sidebar_width() -> f32 {
    260.0
}

pub const MAX_SCROLLBACK: usize = 100_000;

/// `keybindings`, read one line at a time.
///
/// [`de_lenient`] is all-or-nothing per field, which for a map means one bad
/// line throwing away every good one. Here each entry stands on its own: the
/// ones that name a shortcut or a list of shortcuts bind, the ones that do not
/// are logged and dropped. A `keybindings` that is not an object at all falls
/// back to an empty map rather than failing the file.
fn de_keybindings<'de, D>(deserializer: D) -> Result<HashMap<String, KeybindingOverride>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let serde_json::Value::Object(entries) = value else {
        log::warn!("ignoring `keybindings` {value}: expected an object of action name to shortcut");
        return Ok(HashMap::new());
    };
    let mut bindings = HashMap::with_capacity(entries.len());
    for (action, raw) in entries {
        match KeybindingOverride::deserialize(&raw) {
            Ok(binding) => {
                bindings.insert(action, binding);
            }
            Err(e) => log::warn!(
                "ignoring keybinding for {action:?}: {raw} is not a shortcut, \
                 a list of shortcuts, or \"\" to unbind ({e})"
            ),
        }
    }
    Ok(bindings)
}

pub(crate) fn de_lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(T::deserialize(&value).unwrap_or_else(|e| {
        log::warn!("ignoring invalid config value {value}: {e}; using default");
        T::default()
    }))
}

/// `shell`, read the way Settings writes it: no program means the login
/// shell. A hand-edited `"shell": { "args": ["-l"] }` — or any other shape
/// that does not name a program — used to fail the whole file, and every other
/// setting went with it into quarantine.
fn de_shell<'de, D>(deserializer: D) -> Result<Option<ShellConfig>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    if value.is_null() {
        return Ok(None);
    }
    match ShellConfig::deserialize(&value) {
        Ok(shell) if !shell.program.trim().is_empty() => Ok(Some(shell)),
        Ok(_) => Ok(None),
        Err(e) => {
            log::warn!("ignoring invalid shell {value}: {e}; using the login shell");
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notify_mode_holds_back_only_what_is_watched_under_unfocused() {
        for watched in [false, true] {
            assert!(!NotifyMode::Never.allows(watched));
            assert!(NotifyMode::Always.allows(watched));
            assert_eq!(NotifyMode::Unfocused.allows(watched), !watched);
        }
    }

    #[test]
    fn activity_matrix_defaults_badge_waiting_and_failed_only() {
        let cfg = ProgramActivity::default();
        assert!(cfg.waiting.badge);
        assert!(cfg.failed.badge);
        assert!(!cfg.ended.badge);
        assert!(!cfg.channels(ActivityState::Running).badge);
        assert!(cfg.channels(ActivityState::Waiting).badge);
        assert!(cfg.channels(ActivityState::Failed).badge);

        // A config written before the matrix gains the approved badge
        // defaults without touching its other keys.
        let old: Config = serde_json::from_str(r#"{"font_size": 17.0}"#).unwrap();
        assert!(old.program_activity.waiting.badge);
        assert!(old.program_activity.failed.badge);
        assert!(!old.program_activity.ended.badge);

        // A row that was written without the badge key keeps the row's own
        // struct default; only a whole missing row takes the approved one.
        let partial: Config =
            serde_json::from_str(r#"{"program_activity":{"waiting":{"tab":false}}}"#).unwrap();
        assert!(!partial.program_activity.waiting.tab);
        assert!(!partial.program_activity.waiting.badge);

        // A config written before the badge column existed has the marker
        // absent and gets the approved defaults once...
        let mut legacy: Config = serde_json::from_str(
            r#"{"program_activity":{"waiting":{"badge":false},"failed":{"badge":false}}}"#,
        )
        .unwrap();
        legacy.sanitize();
        assert!(legacy.program_activity.waiting.badge);
        assert!(legacy.program_activity.failed.badge);
        assert!(legacy.badge_defaults_applied);

        // ...while a later explicit choice carries the marker and survives.
        let mut chosen: Config = serde_json::from_str(
            r#"{"badge_defaults_applied":true,"program_activity":{"waiting":{"badge":false}}}"#,
        )
        .unwrap();
        chosen.sanitize();
        assert!(!chosen.program_activity.waiting.badge);
    }

    #[test]
    fn running_row_supports_all_four_channels_and_preserves_legacy_defaults() {
        let mut activity = ProgramActivity::default();
        assert!(activity.running.tab);
        assert!(!activity.running.desktop);
        assert!(!activity.running.sound);
        assert!(!activity.running.badge);

        // A legacy config that only serialized `running.tab` must keep
        // desktop, sound, and badge off rather than inheriting `ActivityChannels`'s
        // `desktop: true` default.
        let legacy: Config =
            serde_json::from_str(r#"{"program_activity":{"running":{"tab":true}}}"#).unwrap();
        assert!(legacy.program_activity.running.tab);
        assert!(!legacy.program_activity.running.desktop);
        assert!(!legacy.program_activity.running.sound);
        assert!(!legacy.program_activity.running.badge);

        // Enabling every channel on Running propagates through `channels(Running)`.
        activity.running.desktop = true;
        activity.running.sound = true;
        activity.running.badge = true;
        let ch = activity.channels(ActivityState::Running);
        assert!(ch.tab);
        assert!(ch.desktop);
        assert!(ch.sound);
        assert!(ch.badge);
    }

    #[test]
    fn notification_volume_position_and_blocked_animation_defaults_and_sanitization() {
        let defaults = Config::default();
        assert_eq!(defaults.notification_volume, 1.0);
        assert_eq!(
            defaults.notification_position,
            NotificationPosition::BottomRight
        );
        assert!(defaults.animate_blocked_tabs);

        // Older configs without the new keys deserialize cleanly with defaults.
        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(old.notification_volume, 1.0);
        assert_eq!(old.notification_position, NotificationPosition::BottomRight);
        assert!(old.animate_blocked_tabs);

        // Invalid notification_position falls back leniently without failing parse.
        let bad_pos: Config =
            serde_json::from_str(r#"{"notification_position":"middle-earth"}"#).unwrap();
        assert_eq!(
            bad_pos.notification_position,
            NotificationPosition::BottomRight
        );

        // All 6 grid positions round-trip cleanly.
        for pos in [
            NotificationPosition::TopLeft,
            NotificationPosition::TopCenter,
            NotificationPosition::TopRight,
            NotificationPosition::BottomLeft,
            NotificationPosition::BottomCenter,
            NotificationPosition::BottomRight,
        ] {
            let cfg = Config {
                notification_position: pos,
                ..Default::default()
            };
            let json = serde_json::to_string(&cfg).unwrap();
            let parsed: Config = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed.notification_position, pos);
        }

        // Volume clamps into 0.0..=1.0 and recovers from non-finite values.
        let mut high = Config {
            notification_volume: 1.75,
            ..Default::default()
        };
        high.sanitize();
        assert_eq!(high.notification_volume, 1.0);

        let mut low = Config {
            notification_volume: -0.5,
            ..Default::default()
        };
        low.sanitize();
        assert_eq!(low.notification_volume, 0.0);

        let mut nan = Config {
            notification_volume: f32::NAN,
            ..Default::default()
        };
        nan.sanitize();
        assert_eq!(nan.notification_volume, 1.0);
    }

    #[test]
    fn a_shell_without_a_program_is_the_login_shell_not_a_broken_file() {
        for shell in [
            r#"{"args": ["-l"]}"#,
            r#"{"program": "", "args": []}"#,
            r#"{"program": 5}"#,
            "null",
        ] {
            let text = format!(r#"{{"font_size": 17.0, "shell": {shell}}}"#);
            let cfg: Config = serde_json::from_str(&text).expect("the file still parses");
            assert_eq!(cfg.shell, None, "{shell}");
            assert_eq!(cfg.font_size, 17.0, "the rest of the file is kept");
        }
        let cfg: Config =
            serde_json::from_str(r#"{"shell": {"program": "fish", "args": ["-l"]}}"#).unwrap();
        assert_eq!(
            cfg.shell,
            Some(ShellConfig {
                program: "fish".into(),
                args: vec!["-l".into()]
            })
        );
    }

    #[test]
    fn profile_usage_score_ranks_frequency_and_recency() {
        let now = 100_000_000u64;
        let day = 86_400u64;
        assert_eq!(ProfileUsage::default().score(now), 0.0);
        let a = ProfileUsage {
            count: 10,
            last_used: now,
        };
        let b = ProfileUsage {
            count: 2,
            last_used: now,
        };
        assert!(a.score(now) > b.score(now));
        let recent = ProfileUsage {
            count: 3,
            last_used: now,
        };
        let stale = ProfileUsage {
            count: 3,
            last_used: now - 30 * day,
        };
        assert!(recent.score(now) > stale.score(now));
    }

    /// A config from before the setting keeps asking exactly what it asked
    /// before, and a value this build does not know falls back to that too
    /// rather than failing the file.
    #[test]
    fn confirm_close_defaults_to_asking_when_busy() {
        assert_eq!(Config::default().confirm_close, ConfirmClose::WhenBusy);
        let cfg: Config = serde_json::from_str(r#"{"restore_session": false}"#).unwrap();
        assert_eq!(cfg.confirm_close, ConfirmClose::WhenBusy);
        let cfg: Config = serde_json::from_str(r#"{"confirm_close": "sometimes"}"#).unwrap();
        assert_eq!(cfg.confirm_close, ConfirmClose::WhenBusy);
    }

    #[test]
    fn motion_preference_round_trips_under_its_written_names() {
        for (mode, name) in [
            (MotionPreference::System, "system"),
            (MotionPreference::Reduce, "reduce"),
            (MotionPreference::Snappy, "snappy"),
            (MotionPreference::Fast, "fast"),
            (MotionPreference::Allow, "allow"),
        ] {
            let cfg = Config {
                motion_preference: mode,
                font_size: 18.0,
                theme: "dark".to_string(),
                ..Config::default()
            };
            let json = serde_json::to_value(&cfg).unwrap();
            assert_eq!(json["motion_preference"], name);
            assert_eq!(json["font_size"], 18.0);
            assert_eq!(json["theme"], "dark");
            let back: Config = serde_json::from_value(json).unwrap();
            assert_eq!(back.motion_preference, mode);
            assert_eq!(back.font_size, 18.0);
            assert_eq!(back.theme, "dark");
        }
    }

    #[test]
    fn diff_content_preset_defaults_and_round_trips_leniently() {
        let default = Config::default();
        assert_eq!(default.diff_view, DiffViewMode::Split);
        assert_eq!(default.diff_content_preset, DiffContentPreset::Minimal);
        for input in [
            "{}",
            r#"{"diff_content_preset": "future"}"#,
            r#"{"diff_content_preset": 9}"#,
        ] {
            let config: Config = serde_json::from_str(input).unwrap();
            assert_eq!(config.diff_content_preset, DiffContentPreset::Minimal);
            assert_eq!(config.diff_view, DiffViewMode::Split);
        }
        for (preset, name) in [
            (DiffContentPreset::Minimal, "minimal"),
            (DiffContentPreset::Full, "full"),
        ] {
            let config = Config {
                diff_content_preset: preset,
                ..default.clone()
            };
            let json = serde_json::to_value(&config).unwrap();
            assert_eq!(json["diff_content_preset"], name);
            let reloaded: Config = serde_json::from_value(json).unwrap();
            assert_eq!(reloaded.diff_content_preset, preset);
            assert_eq!(reloaded.diff_view, DiffViewMode::Split);
        }
    }

    #[test]
    fn a_config_without_motion_preference_follows_system_without_touching_other_keys() {
        let config: Config =
            serde_json::from_str(r#"{"font_size": 19.0, "theme": "dark"}"#).unwrap();
        assert_eq!(config.motion_preference, MotionPreference::System);
        assert_eq!(config.font_size, 19.0);
        assert_eq!(config.theme, "dark");

        let invalid: Config = serde_json::from_str(
            r#"{"motion_preference": "less", "font_size": 19.0, "theme": "dark"}"#,
        )
        .unwrap();
        assert_eq!(invalid.motion_preference, MotionPreference::System);
        assert_eq!(invalid.font_size, 19.0);
        assert_eq!(invalid.theme, "dark");
    }

    #[test]
    fn confirm_close_round_trips_under_its_written_names() {
        for (mode, name) in [
            (ConfirmClose::Never, "never"),
            (ConfirmClose::WhenBusy, "when-busy"),
            (ConfirmClose::Always, "always"),
        ] {
            let cfg = Config {
                confirm_close: mode,
                ..Config::default()
            };
            let json = serde_json::to_value(&cfg).unwrap();
            assert_eq!(json["confirm_close"], name);
            let back: Config = serde_json::from_value(json).unwrap();
            assert_eq!(back.confirm_close, mode);
        }
    }

    #[test]
    fn ssh_warn_on_close_and_frecency_round_trip() {
        let mut cfg = Config::default();
        assert!(!cfg.ssh_warn_on_close);
        cfg.ssh_warn_on_close = true;
        let id = uuid::Uuid::new_v4();
        cfg.ssh_profile_frecency.insert(
            id,
            ProfileUsage {
                count: 4,
                last_used: 42,
            },
        );
        // The count travels in the servers file now (#911), so the round
        // trip is through disk rather than through `config.json`'s serde.
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        cfg.try_save_to(&config).unwrap();
        let (back, _) = Config::load_from(&config);
        assert!(back.ssh_warn_on_close);
        assert_eq!(back.ssh_profile_frecency.get(&id).unwrap().count, 4);
    }

    /// The upgrade path, which is the whole reason `link_file_open` is an
    /// `Option`: whichever way a config written before this key existed is
    /// read, it has to keep doing what it did yesterday.
    #[test]
    fn link_file_open_takes_its_default_from_the_config_it_upgrades() {
        let mut had_a_command: Config =
            serde_json::from_str(r#"{"link_file_command":"code --goto {path}"}"#).unwrap();
        had_a_command.sanitize();
        assert_eq!(
            had_a_command.file_open_mode(),
            LinkFileOpen::Command,
            "someone who pointed this at their own editor asked for it and keeps it"
        );
        assert_eq!(
            had_a_command.link_file_command.as_deref(),
            Some("code --goto {path}")
        );

        let mut had_none: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        had_none.sanitize();
        assert_eq!(
            had_none.file_open_mode(),
            LinkFileOpen::Internal,
            "everyone else was silently getting the OS file association"
        );

        // A command that only ever held whitespace is no command at all —
        // `sanitize` drops it, and the mode must not be decided on the corpse.
        let mut blank: Config = serde_json::from_str(r#"{"link_file_command":"   "}"#).unwrap();
        blank.sanitize();
        assert_eq!(blank.link_file_command, None);
        assert_eq!(blank.file_open_mode(), LinkFileOpen::Internal);

        let mut chosen: Config =
            serde_json::from_str(r#"{"link_file_open":"system","link_file_command":"code"}"#)
                .unwrap();
        chosen.sanitize();
        assert_eq!(
            chosen.file_open_mode(),
            LinkFileOpen::System,
            "an explicit choice outranks whatever the command box holds"
        );

        let json = serde_json::to_string(&chosen).unwrap();
        assert!(json.contains("\"link_file_open\":\"system\""), "persisted");
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.file_open_mode(), LinkFileOpen::System);

        // Unknown values fall back rather than refusing the whole file.
        let garbage: Config = serde_json::from_str(r#"{"link_file_open":"emacs"}"#).unwrap();
        assert_eq!(garbage.file_open_mode(), LinkFileOpen::Internal);
    }

    #[test]
    fn sidebar_auto_grouping_defaults_on_and_round_trips() {
        assert!(Config::default().sidebar_auto_grouping);
        let off: Config = serde_json::from_str(r#"{"sidebar_auto_grouping":false}"#).unwrap();
        assert!(!off.sidebar_auto_grouping);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.sidebar_auto_grouping, "persisted");
    }

    #[test]
    fn dim_inactive_panes_defaults_on_and_round_trips() {
        assert!(Config::default().dim_inactive_panes);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(old.dim_inactive_panes);

        let off: Config = serde_json::from_str(r#"{"dim_inactive_panes": false}"#).unwrap();
        assert!(!off.dim_inactive_panes);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.dim_inactive_panes);
    }

    #[test]
    fn pane_density_defaults_comfortable_round_trips_and_falls_back_leniently() {
        assert_eq!(Config::default().pane_density, PaneDensity::Comfortable);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(old.pane_density, PaneDensity::Comfortable);

        let compact: Config = serde_json::from_str(r#"{"pane_density": "compact"}"#).unwrap();
        assert_eq!(compact.pane_density, PaneDensity::Compact);
        let json = serde_json::to_string(&compact).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.pane_density, PaneDensity::Compact);

        let invalid: Config = serde_json::from_str(r#"{"pane_density": "unknown"}"#).unwrap();
        assert_eq!(invalid.pane_density, PaneDensity::Comfortable);
    }

    #[test]
    fn pane_header_visibility_defaults_show_on_hover_round_trips_and_falls_back_leniently() {
        assert_eq!(
            Config::default().pane_header_visibility,
            PaneHeaderVisibility::ShowOnHover
        );

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(
            old.pane_header_visibility,
            PaneHeaderVisibility::ShowOnHover
        );

        for (raw, expected) in [
            ("always", PaneHeaderVisibility::Always),
            ("show-on-hover", PaneHeaderVisibility::ShowOnHover),
            ("hidden", PaneHeaderVisibility::Hidden),
        ] {
            let parsed: Config =
                serde_json::from_str(&format!(r#"{{"pane_header_visibility": "{raw}"}}"#)).unwrap();
            assert_eq!(parsed.pane_header_visibility, expected);
            let json = serde_json::to_string(&parsed).unwrap();
            let back: Config = serde_json::from_str(&json).unwrap();
            assert_eq!(back.pane_header_visibility, expected);
        }

        let invalid: Config =
            serde_json::from_str(r#"{"pane_header_visibility": "bogus"}"#).unwrap();
        assert_eq!(
            invalid.pane_header_visibility,
            PaneHeaderVisibility::ShowOnHover
        );
    }

    #[test]
    fn fill_padding_with_program_colors_defaults_off_and_round_trips() {
        assert!(!Config::default().fill_padding_with_program_colors);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(!old.fill_padding_with_program_colors);

        let on: Config =
            serde_json::from_str(r#"{"fill_padding_with_program_colors": true}"#).unwrap();
        assert!(on.fill_padding_with_program_colors);
        let json = serde_json::to_string(&on).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.fill_padding_with_program_colors);
    }

    #[test]
    fn tsp_enabled_defaults_true_and_round_trips() {
        assert!(Config::default().tsp_enabled);

        let old: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(old.tsp_enabled);

        let off: Config = serde_json::from_str(r#"{"tsp_enabled": false}"#).unwrap();
        assert!(!off.tsp_enabled);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.tsp_enabled);
    }

    #[test]
    fn theme_follow_system_defaults_and_round_trips() {
        let cfg: Config = serde_json::from_str(r#"{"theme_preset":"dracula"}"#).unwrap();
        assert!(!cfg.theme_follow_system);
        assert_eq!(cfg.theme_preset_light, "light");
        assert_eq!(cfg.theme_preset_dark, "dark");
        assert_eq!(cfg.theme_preset, "dracula");
        // The palette rescue defaults on, and survives a round trip either way.
        assert!(cfg.theme_legible_palette);

        let cfg = Config {
            theme_follow_system: true,
            theme_preset_light: "one_light".to_string(),
            theme_preset_dark: "dracula".to_string(),
            ..Config::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(back.theme_follow_system);
        assert_eq!(back.theme_preset_light, "one_light");
        assert_eq!(back.theme_preset_dark, "dracula");

        let off: Config = serde_json::from_str(r#"{"theme_legible_palette":false}"#).unwrap();
        assert!(!off.theme_legible_palette);
        let json = serde_json::to_string(&off).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert!(!back.theme_legible_palette);
    }

    #[test]
    fn font_features_are_optional_and_parse_as_gpui_features() {
        let cfg: Config =
            serde_json::from_str(r#"{"font_features":{"calt":true,"liga":1}}"#).unwrap();
        let features = cfg.font_features.expect("font features should parse");
        assert_eq!(features.is_calt_enabled(), Some(true));
        assert!(
            features
                .tag_value_list()
                .iter()
                .any(|(tag, value)| tag == "liga" && *value == 1)
        );

        let default_cfg = Config::default();
        assert!(default_cfg.font_features.is_none());
    }

    #[test]
    fn font_thicken_defaults_on_and_reads_an_explicit_off() {
        // On is what lyrel drew before the key existed, so a config that never
        // names it must keep rendering exactly as it did.
        let cfg: Config = serde_json::from_str("{}").unwrap();
        assert!(cfg.font_thicken);
        assert!(Config::default().font_thicken);

        let cfg: Config = serde_json::from_str(r#"{"font_thicken":false}"#).unwrap();
        assert!(!cfg.font_thicken);
    }

    #[test]
    fn font_features_round_trip_to_integer_valued_json() {
        let features: FontFeatures =
            serde_json::from_str(r#"{"calt":true,"liga":1,"ss01":0,"zero":false}"#).unwrap();
        assert_eq!(
            features.tag_value_list(),
            &[
                ("calt".to_string(), 1),
                ("liga".to_string(), 1),
                ("ss01".to_string(), 0),
                ("zero".to_string(), 0),
            ]
        );

        let json = serde_json::to_string(&features).unwrap();
        assert_eq!(json, r#"{"calt":1,"liga":1,"ss01":0,"zero":0}"#);
        let back: FontFeatures = serde_json::from_str(&json).unwrap();
        assert_eq!(back, features);
        assert_eq!(serde_json::to_string(&back).unwrap(), json);
    }

    #[test]
    fn font_features_skip_bad_tags_and_values_instead_of_failing() {
        let features: FontFeatures = serde_json::from_str(
            r#"{"toolong":1,"ss":1,"calt":true,"liga":null,"kern":-1,"dlig":1.5}"#,
        )
        .unwrap();
        assert_eq!(features.tag_value_list(), &[("calt".to_string(), 1)]);
    }

    #[test]
    fn font_features_survive_a_config_round_trip() {
        let cfg: Config =
            serde_json::from_str(r#"{"font_features":{"calt":true,"liga":1}}"#).unwrap();
        let json = serde_json::to_string(&cfg).unwrap();
        let back: Config = serde_json::from_str(&json).unwrap();
        assert_eq!(back.font_features, cfg.font_features);
        assert_eq!(
            back.font_features.as_ref().map(|f| f.tag_value_list()),
            Some(&[("calt".to_string(), 1), ("liga".to_string(), 1)][..])
        );
    }

    #[test]
    fn stale_override_keys_are_ignored() {
        let cfg: Config = serde_json::from_str(
            r##"{"font_size": 20.0, "colors": {"border": "#fff"}, "ansi_colors": {"color1": "#f00"}}"##,
        )
        .expect("stale override keys must be ignored");
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.theme_preset, "light");
    }

    #[test]
    fn sanitize_clamps_degenerate_font_metrics() {
        let sanitized = |font_size: f32, line_height: f32| {
            let mut cfg = Config {
                font_size,
                line_height,
                ..Config::default()
            };
            cfg.sanitize();
            (cfg.font_size, cfg.line_height)
        };

        let (fs, lh) = sanitized(0.0, 0.0);
        assert!(fs >= 4.0, "font_size clamped above zero");
        assert!(lh >= 0.5, "line_height clamped above zero");

        let (fs, lh) = sanitized(f32::NAN, f32::INFINITY);
        assert!(fs.is_finite() && fs > 0.0);
        assert!(lh.is_finite() && lh > 0.0);

        assert_eq!(sanitized(15.0, 1.4), (15.0, 1.4));
    }

    #[test]
    fn sanitize_clamps_to_the_same_bounds_the_gui_steps_within() {
        // The GUI used to clamp to its own, narrower pair, so a config-legal
        // value landed outside the stepper's range and one click pushed it the
        // wrong way. The bounds are one shared set now: `LyrelApp::set_font_size`
        // and `set_line_height` clamp to these very constants, which is what
        // makes the steppers and the Ctrl+=/Ctrl+- keys agree with the file
        // (#550).
        //
        // The numbers themselves are the support surface
        // `website/src/content/docs/reference/configuration.mdx` publishes, so pin them: narrowing
        // either side is a documented behaviour change, not a refactor.
        assert_eq!((FONT_SIZE_MIN, FONT_SIZE_MAX), (4.0, 256.0));
        assert_eq!((LINE_HEIGHT_MIN, LINE_HEIGHT_MAX), (0.5, 4.0));

        // A value at either edge survives sanitize unchanged, so the stepper
        // has somewhere to stop rather than a value that keeps being rewritten.
        let mut cfg = Config {
            font_size: FONT_SIZE_MIN,
            line_height: LINE_HEIGHT_MAX,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.font_size, FONT_SIZE_MIN);
        assert_eq!(cfg.line_height, LINE_HEIGHT_MAX);

        // And a value past an edge lands *on* that edge — the direction the
        // step was going — rather than anywhere else.
        let mut cfg = Config {
            font_size: 1_000.0,
            line_height: 0.1,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.font_size, FONT_SIZE_MAX, "over the top clamps down");
        assert_eq!(
            cfg.line_height, LINE_HEIGHT_MIN,
            "under the floor clamps up"
        );

        // The values the issue was reported with: both are legal, so sanitize
        // leaves them alone, and the steppers now step from where they are.
        let mut cfg = Config {
            font_size: 50.0,
            line_height: 3.0,
            ..Config::default()
        };
        cfg.sanitize();
        assert_eq!((cfg.font_size, cfg.line_height), (50.0, 3.0));
        // Both are inside the range the steppers clamp to, which is the whole
        // point: `50 + 1` and `3.0 - 0.05` are legal, so neither click can be
        // turned around by a clamp.
        const _: () = assert!(50.0 + 1.0 <= FONT_SIZE_MAX && 3.0 - 0.05 >= LINE_HEIGHT_MIN);
    }

    #[test]
    fn ui_font_family_defaults_to_none_and_sanitizes_blank_to_none() {
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.ui_font_family, None);

        let mut cfg: Config = serde_json::from_str(r#"{"ui_font_family": "  "}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.ui_font_family, None);

        let mut cfg: Config = serde_json::from_str(r#"{"ui_font_family": "Inter"}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.ui_font_family, Some("Inter".to_string()));
    }

    #[test]
    fn editor_font_family_defaults_to_none_and_sanitizes_blank_to_none() {
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.editor_font_family, None);

        let mut cfg: Config = serde_json::from_str(r#"{"editor_font_family": "  "}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.editor_font_family, None);

        let mut cfg: Config =
            serde_json::from_str(r#"{"editor_font_family": "JetBrains Mono"}"#).unwrap();
        cfg.sanitize();
        assert_eq!(cfg.editor_font_family, Some("JetBrains Mono".to_string()));
    }

    #[test]
    fn editor_font_size_defaults_and_clamps_on_sanitize() {
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.editor_font_size, EDITOR_FONT_SIZE_DEFAULT);

        let sanitized = |editor_font_size: f32| {
            let mut cfg = Config {
                editor_font_size,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.editor_font_size
        };

        assert_eq!(sanitized(0.0), EDITOR_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(f32::NAN), EDITOR_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(-4.0), EDITOR_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(2.0), EDITOR_FONT_SIZE_MIN);
        assert_eq!(sanitized(120.0), EDITOR_FONT_SIZE_MAX);
        assert_eq!(sanitized(15.0), 15.0);
    }

    #[test]
    fn a_config_written_before_ui_font_size_existed_keeps_the_chrome_it_had() {
        // The whole interface is laid out against this, so a missing field
        // must not resolve to serde's 0.0 — that collapses every window the
        // user already has, on upgrade, without them touching a setting.
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.ui_font_size, UI_FONT_SIZE_DEFAULT);
    }

    #[test]
    fn sanitize_holds_ui_font_size_to_sizes_the_layout_survives() {
        let sanitized = |ui_font_size: f32| {
            let mut cfg = Config {
                ui_font_size,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.ui_font_size
        };

        assert_eq!(sanitized(0.0), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(f32::NAN), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(-3.0), UI_FONT_SIZE_DEFAULT);
        assert_eq!(sanitized(1000.0), UI_FONT_SIZE_MAX);
        assert_eq!(sanitized(2.0), UI_FONT_SIZE_MIN);
        // A size the user actually picked comes back untouched.
        assert_eq!(sanitized(18.0), 18.0);
    }

    struct TestDir(std::path::PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("lyrel-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_writes_through_a_symlink_instead_of_replacing_it() {
        let dir = TestDir::new("symlink");
        let real = dir.path().join("dotfiles-config.json");
        std::fs::write(&real, b"old").unwrap();
        let link = dir.path().join("config.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, b"new").unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "config.json must stay a symlink"
        );
        assert_eq!(std::fs::read(&real).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_follows_relative_and_dangling_symlinks() {
        let dir = TestDir::new("symlink-relative");
        std::fs::create_dir(dir.path().join("dotfiles")).unwrap();
        let link = dir.path().join("config.json");
        // Relative to the link's own directory, and not created yet.
        std::os::unix::fs::symlink("dotfiles/config.json", &link).unwrap();
        write_atomic(&link, b"fresh").unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read(dir.path().join("dotfiles/config.json")).unwrap(),
            b"fresh"
        );
        let leftover: Vec<_> = std::fs::read_dir(dir.path().join("dotfiles"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover.is_empty(), "temp file should be renamed away");
    }

    #[test]
    fn write_atomic_replaces_contents_and_leaves_no_temp() {
        let dir = TestDir::new("atomic");
        let target = dir.path().join("data.json");
        write_atomic(&target, b"first").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
        write_atomic(&target, b"second-longer-and-then-short").unwrap();
        write_atomic(&target, b"3rd").unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "3rd");
        let leftover: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftover.is_empty(), "temp file should be renamed away");
    }

    #[test]
    fn left_navigation_upgrade_preserves_other_preferences_and_files() {
        for position in ["top", "left", "diagonal"] {
            let dir = TestDir::new(&format!("left-navigation-{position}"));
            let path = dir.path().join("config.json");
            let original = serde_json::json!({
                "tab_bar_position": position,
                "auto_hide_titlebar_buttons": true,
                "theme_preset": "dark", "font_size": 19.0,
                "ui_font_family": "Example UI", "window_opacity": 0.73,
                "sidebar_collapsed": true, "sidebar_width": 315.0,
                "keybindings": { "SplitRight": "ctrl-alt-d" },
                "future_preferences": { "keep": [1, "中文", false] }
            });
            std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
            let unrelated = dir.path().join("workspace.json");
            std::fs::write(&unrelated, b"untouched").unwrap();
            let (loaded, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(loaded.font_size, 19.0);
            assert_eq!(loaded.window_opacity, Some(0.73));
            assert!(loaded.sidebar_collapsed);
            let mut expected = original;
            expected.as_object_mut().unwrap().remove("tab_bar_position");
            expected
                .as_object_mut()
                .unwrap()
                .remove("auto_hide_titlebar_buttons");
            let migrated = std::fs::read(&path).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&migrated).unwrap(),
                expected
            );
            let (_, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(
                std::fs::read(&path).unwrap(),
                migrated,
                "migration is idempotent"
            );
            assert_eq!(std::fs::read(&unrelated).unwrap(), b"untouched");
        }
    }

    #[test]
    fn behavior_enums_fall_back_leniently_on_bad_values() {
        let cfg: Config = serde_json::from_str(
            r#"{"font_size": 20.0, "new_tab_position": "middle", "notify_on_command_finish": "sometimes", "tab_bar_position": "diagonal"}"#,
        )
        .expect("a bad enum value must not fail the whole parse");
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.new_tab_position, NewTabPosition::AfterCurrent);
        assert_eq!(cfg.notify_on_command_finish, NotifyMode::Unfocused);

        let cfg: Config = serde_json::from_str(
            r#"{"new_tab_position": "end", "notify_on_command_finish": "always", "tab_bar_position": "top"}"#,
        )
        .unwrap();
        assert_eq!(cfg.new_tab_position, NewTabPosition::End);
        assert_eq!(cfg.notify_on_command_finish, NotifyMode::Always);
    }

    #[test]
    fn working_directory_defaults_to_inherit_and_parses_kebab() {
        let cfg = Config::default();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Inherit);
        assert!(cfg.working_directory.path.is_empty());

        let cfg: Config = serde_json::from_str(
            r#"{"working_directory": {"strategy": "custom", "path": "/tmp/x"}}"#,
        )
        .unwrap();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Custom);
        assert_eq!(cfg.working_directory.path, "/tmp/x");

        let cfg: Config =
            serde_json::from_str(r#"{"working_directory": {"strategy": "elsewhere"}}"#).unwrap();
        assert_eq!(cfg.working_directory.strategy, WdStrategy::Inherit);
    }

    #[test]
    fn sanitize_clamps_scroll_multiplier_into_band() {
        let clamp = |m: f32| {
            let mut cfg = Config {
                mouse_scroll_multiplier: m,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.mouse_scroll_multiplier
        };
        assert_eq!(clamp(1.0), 1.0);
        assert_eq!(clamp(0.0), 1.0);
        assert_eq!(clamp(-3.0), 1.0);
        assert_eq!(clamp(100.0), 10.0);
        assert_eq!(clamp(0.01), 0.1);
    }

    /// A width the user dropped the divider at has to come back where they left
    /// it. `sanitize` holds `document_ratio` to a band; the divider clamps to
    /// the same one, through these constants, so nothing it can write is
    /// something the next launch moves. The regression this pins: the drag used
    /// to clamp in pixels alone, so a column pushed against either edge of a
    /// wide window was saved outside the band and reopened hundreds of points
    /// from where it was dropped.
    #[test]
    fn sanitize_holds_document_ratio_to_the_band_the_divider_clamps_to() {
        let clamp = |r: f32| {
            let mut cfg = Config {
                document_ratio: r,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.document_ratio
        };
        // Both edges are legal, so a divider dropped on one has somewhere to
        // stop rather than a value that keeps being rewritten.
        assert_eq!(clamp(DOCUMENT_RATIO_MIN), DOCUMENT_RATIO_MIN);
        assert_eq!(clamp(DOCUMENT_RATIO_MAX), DOCUMENT_RATIO_MAX);
        for stop in DOCUMENT_RATIO_STOPS {
            assert_eq!(clamp(stop), stop, "a named width must survive the file");
        }
        assert_eq!(clamp(0.05), DOCUMENT_RATIO_MIN);
        assert_eq!(clamp(0.95), DOCUMENT_RATIO_MAX);
        assert_eq!(clamp(0.0), default_document_ratio());
        assert_eq!(clamp(-1.0), default_document_ratio());
        assert_eq!(clamp(f32::NAN), default_document_ratio());
    }

    #[test]
    fn sanitize_clamps_window_opacity_override() {
        let clamp = |o: Option<f32>| {
            let mut cfg = Config {
                window_opacity: o,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.window_opacity
        };
        assert_eq!(clamp(None), None);
        assert_eq!(clamp(Some(0.8)), Some(0.8));
        assert_eq!(clamp(Some(0.0)), Some(0.2));
        assert_eq!(clamp(Some(2.0)), Some(1.0));
        assert_eq!(clamp(Some(f32::NAN)), None);
    }

    #[test]
    fn window_backdrop_defaults_and_round_trips_leniently() {
        let cfg = Config::default();
        assert_eq!(cfg.window_backdrop, WindowBackdrop::Auto);

        let text = serde_json::to_string(&Config {
            window_backdrop: WindowBackdrop::MicaAlt,
            ..Config::default()
        })
        .unwrap();
        assert!(text.contains("\"window_backdrop\":\"mica-alt\""));

        let restored: Config = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.window_backdrop, WindowBackdrop::MicaAlt);

        let blur: Config = serde_json::from_str(r#"{"window_backdrop":"blur"}"#).unwrap();
        assert_eq!(blur.window_backdrop, WindowBackdrop::Blur);

        // Unknown values fall back to Auto instead of rejecting the whole config.
        let lenient: Config = serde_json::from_str(r#"{"window_backdrop":"nope"}"#).unwrap();
        assert_eq!(lenient.window_backdrop, WindowBackdrop::Auto);
    }

    #[test]
    fn sanitize_clamps_scrollback_into_band() {
        let clamp = |n: usize| {
            let mut cfg = Config {
                scrollback_limit: n,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.scrollback_limit
        };
        assert_eq!(clamp(0), 100);
        assert_eq!(clamp(10_000), 10_000);
        assert_eq!(clamp(usize::MAX), MAX_SCROLLBACK);
    }

    #[test]
    fn new_terminal_prefs_default_and_parse_leniently() {
        let cfg = Config::default();
        assert!(cfg.restore_session);
        assert!(cfg.disk_history);
        assert!(cfg.mouse_reporting);
        assert!(cfg.prompt_editor);
        assert!(cfg.tab_completion);
        assert!(cfg.history_search);
        assert_eq!(cfg.notify_threshold_secs, 10);
        assert_eq!(cfg.bell, BellMode::None);

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(cfg.restore_session);
        assert!(cfg.disk_history);
        assert!(cfg.mouse_reporting);
        assert!(cfg.prompt_editor);
        assert!(cfg.tab_completion);
        assert!(cfg.history_search);
        assert_eq!(cfg.notify_threshold_secs, 10);
        assert_eq!(cfg.bell, BellMode::None);

        let cfg: Config = serde_json::from_str(r#"{"disk_history": false}"#).unwrap();
        assert!(!cfg.disk_history);

        let cfg: Config = serde_json::from_str(r#"{"tab_completion": false}"#).unwrap();
        assert!(!cfg.tab_completion);
        let cfg: Config = serde_json::from_str(r#"{"history_search": false}"#).unwrap();
        assert!(!cfg.history_search);
        let cfg: Config = serde_json::from_str(r#"{"prompt_editor": false}"#).unwrap();
        assert!(!cfg.prompt_editor);

        let cfg: Config = serde_json::from_str(
            r#"{"restore_session": false, "mouse_reporting": false, "bell": "audible"}"#,
        )
        .unwrap();
        assert!(!cfg.restore_session);
        assert!(!cfg.mouse_reporting);
        assert_eq!(cfg.bell, BellMode::Audible);

        let cfg: Config = serde_json::from_str(r#"{"bell": "both"}"#).unwrap();
        assert_eq!(cfg.bell, BellMode::Both);

        let cfg: Config = serde_json::from_str(r#"{"bell": "loud"}"#).unwrap();
        assert_eq!(cfg.bell, BellMode::None);

        assert_eq!(serde_json::to_string(&BellMode::Both).unwrap(), "\"both\"");

        let toolbar: ToolbarVisibility = serde_json::from_str(r#"{"cpu": false}"#).unwrap();
        assert!(!toolbar.cpu);
        assert!(toolbar.panel_info);
        assert!(toolbar.panel_files);
        assert!(toolbar.panel_scm);
        assert!(toolbar.panel_github);
        assert!(toolbar.panel_sessions);
        assert!(toolbar.panel_monitor);
        assert!(toolbar.panel_browser);
        assert!(toolbar.any_right_panel_tool_visible());
        assert_eq!(
            toolbar.first_visible_right_panel_tool(),
            Some(RightPanelTab::Info)
        );
    }

    /// #668: a config written on a Mac travels to a Linux box, where the
    /// platform modifier is a different key — so the *choice* is stored, not
    /// the key it resolves to. Unset, or unknown, the wheel does not zoom.
    #[test]
    fn the_zoom_modifier_round_trips_and_falls_back() {
        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "none"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::None);

        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "alt"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::Alt);

        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "platform"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::Platform);

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::None);

        let cfg: Config = serde_json::from_str(r#"{"mouse_zoom_modifier": "meta"}"#).unwrap();
        assert_eq!(cfg.mouse_zoom_modifier, MouseZoomModifier::None);

        assert_eq!(
            serde_json::to_string(&MouseZoomModifier::None).unwrap(),
            "\"none\""
        );
    }

    #[test]
    fn sanitize_clamps_notify_threshold_into_band() {
        let clamp = |n: u64| {
            let mut cfg = Config {
                notify_threshold_secs: n,
                ..Config::default()
            };
            cfg.sanitize();
            cfg.notify_threshold_secs
        };
        assert_eq!(clamp(0), 1);
        assert_eq!(clamp(10), 10);
        assert_eq!(clamp(100_000), 3600);
    }

    #[test]
    fn sanitize_normalizes_blank_http_proxy_to_none() {
        let normalize = |proxy: Option<&str>| {
            let mut cfg = Config {
                http_proxy: proxy.map(String::from),
                ..Config::default()
            };
            cfg.sanitize();
            cfg.http_proxy
        };
        assert_eq!(normalize(None), None);
        assert_eq!(normalize(Some("")), None);
        assert_eq!(normalize(Some("   ")), None);
        assert_eq!(
            normalize(Some("  http://127.0.0.1:7890 ")),
            Some("http://127.0.0.1:7890".to_string())
        );
    }

    #[test]
    fn system_ui_language_mapping_requires_unambiguous_simplified_chinese() {
        for (tag, expected) in [
            (Some("zh-Hans"), "zh-CN"),
            (Some("zh-Hans-TW"), "zh-CN"),
            (Some("ZH_hAnS_hk"), "zh-CN"),
            (Some("zh-CN"), "zh-CN"),
            (Some("zh-SG"), "zh-CN"),
            (Some("zh-Hant-CN"), "en"),
            (Some("zh-Hant"), "en"),
            (Some("zh-TW"), "en"),
            (Some("zh-HK"), "en"),
            (Some("zh-MO"), "en"),
            (Some("zh"), "en"),
            (Some("en-CN"), "en"),
            (Some("ja-JP"), "en"),
            (Some("ru-RU"), "en"),
            (Some(""), "en"),
            (None, "en"),
        ] {
            assert_eq!(resolve_gui_language("system", tag), expected, "{tag:?}");
            assert_eq!(resolve_gui_language("en", tag), "en");
            assert_eq!(resolve_gui_language("zh-CN", tag), "zh-CN");
            assert_eq!(resolve_gui_language("ja-JP", tag), "en");
        }
    }

    #[test]
    fn restarting_system_mode_re_resolves_without_replacing_the_saved_mode() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        Config::default().try_save_to(&path).unwrap();
        let first = Config::load_from(&path).0;
        assert_eq!(
            resolve_gui_language(&first.gui_language, Some("zh-CN")),
            "zh-CN"
        );
        first.try_save_to(&path).unwrap();
        let restarted = Config::load_from(&path).0;
        assert_eq!(restarted.gui_language, "system");
        assert_eq!(
            resolve_gui_language(&restarted.gui_language, Some("zh-TW")),
            "en"
        );
    }

    #[test]
    fn gui_language_defaults_to_system_without_overriding_explicit_choices() {
        assert_eq!(Config::default().gui_language, "system");
        let missing: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.gui_language, "system");
        for choice in ["system", "en", "zh-CN"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.json");
            let config = Config {
                gui_language: choice.into(),
                ..Config::default()
            };
            config.try_save_to(&path).unwrap();
            let (restarted, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(restarted.gui_language, choice);
        }
    }

    #[test]
    fn unsupported_gui_language_preserves_other_settings_and_does_not_rewrite_on_load() {
        for choice in ["ja-JP", "ru-RU", "ko", "", "SYSTEM"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.json");
            let original = serde_json::json!({"gui_language": choice, "font_size": 21.0});
            let bytes = serde_json::to_vec(&original).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let (config, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(config.gui_language, "en");
            assert_eq!(config.font_size, 21.0);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            config.try_save_to(&path).unwrap();
            assert_eq!(Config::load_from(&path).0.gui_language, "en");
        }
    }

    #[test]
    fn keybinding_preset_and_prefix_default_and_round_trip() {
        let cfg = Config::default();
        assert_eq!(cfg.keybinding_preset, "default");
        assert_eq!(cfg.prefix, "ctrl-b");

        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert_eq!(cfg.keybinding_preset, "default");
        assert_eq!(cfg.prefix, "ctrl-b");

        let cfg: Config =
            serde_json::from_str(r#"{"keybinding_preset": "tmux", "prefix": "ctrl-a"}"#).unwrap();
        assert_eq!(cfg.keybinding_preset, "tmux");
        assert_eq!(cfg.prefix, "ctrl-a");
    }

    #[test]
    fn default_font_fallbacks_are_platform_appropriate() {
        let defaults = default_font_fallbacks();
        assert!(!defaults.is_empty());

        for name in platform_last_resort_fallbacks() {
            assert!(
                defaults.iter().any(|f| f == name),
                "default chain {defaults:?} omits stock face {name}"
            );
        }

        let maple = defaults.iter().position(|f| f == "Maple Mono NF CN");
        let maple = maple.expect("the exact-fit CJK face must stay in the chain");
        for name in platform_last_resort_fallbacks() {
            let stock = defaults.iter().position(|f| f == name).unwrap();
            assert!(maple < stock, "{name} must not preempt Maple Mono NF CN");
        }

        if !cfg!(target_os = "macos") {
            for name in ["Menlo", "Apple Color Emoji"] {
                assert!(
                    !defaults.iter().any(|f| f == name),
                    "{name} ships only with macOS"
                );
            }
        }
    }

    #[test]
    fn config_deserialize_fills_missing_fields_from_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"font_size": 20.0}"#).unwrap();
        assert_eq!(cfg.font_size, 20.0);
        assert_eq!(cfg.line_height, 1.4);
        assert_eq!(cfg.font_family, "Hack");
        assert_eq!(cfg.theme_preset, "light");
        assert!(cfg.keybindings.is_empty());
    }

    #[test]
    fn retired_markdown_preview_is_ignored_and_omitted_from_normal_writes() {
        for preview in [false, true] {
            let cfg: Config = serde_json::from_value(serde_json::json!({
                "editor_markdown_preview": preview,
                "editor_soft_wrap": true,
                "font_size": 20.0,
            }))
            .expect("retired preferences remain valid unknown keys");
            assert!(cfg.editor_soft_wrap);
            assert_eq!(cfg.font_size, 20.0);
            let written = serde_json::to_value(&cfg).unwrap();
            assert!(written.get("editor_markdown_preview").is_none());
            assert_eq!(written["editor_soft_wrap"], true);
            assert_eq!(written["font_size"], 20.0);
        }
    }

    #[test]
    fn keybindings_take_a_chord_or_a_list_and_write_back_what_they_read() {
        // A string is the shape every config written before #868 has, from the
        // Settings page and by hand; a list is the one that replaces an
        // action's chords outright. Both have to load, and a save must not turn
        // one into the other — the two mean different things.
        let written = serde_json::json!({
            "NextTab": "cmd-shift-]",
            "AlternatePaste": "",
            "PrevTab": ["cmd-shift-[", "ctrl-shift-tab"],
            "SplitRight": [],
        });
        let cfg: Config =
            serde_json::from_value(serde_json::json!({ "keybindings": written.clone() }))
                .expect("both shapes load");
        assert_eq!(cfg.keybindings.len(), 4);
        assert_eq!(serde_json::to_value(&cfg.keybindings).unwrap(), written);
    }

    #[test]
    fn a_keybinding_line_that_cannot_be_read_does_not_take_the_config_with_it() {
        // #901: one unreadable line used to fail the whole `Config`. The loader
        // then quarantines config.json and starts on built-in defaults, so
        // every rebinding in the file — the point of the file — came back as
        // the shipped default, and the next settings write made that permanent.
        let cfg: Config = serde_json::from_str(
            r#"{"font_size": 20.0,
                "keybindings": {"ActivateTab1": null, "ActivateTab2": 2,
                                "ActivateTab3": {"key": "alt-shift-3"},
                                "ActivateTab4": [], "NextTab": "ctrl-alt-]"}}"#,
        )
        .expect("a bad keybinding line must not fail the file");
        assert_eq!(cfg.font_size, 20.0, "the rest of the file still loads");
        assert_eq!(
            serde_json::to_value(&cfg.keybindings).unwrap(),
            serde_json::json!({"ActivateTab4": [], "NextTab": "ctrl-alt-]"}),
            "the readable lines survive and the unreadable ones are dropped"
        );

        // And a `keybindings` that is not a map at all is no reason to hand
        // the user back default fonts, themes and everything else.
        let odd: Config = serde_json::from_str(r#"{"font_size": 20.0, "keybindings": []}"#)
            .expect("a keybindings of the wrong shape must not fail the file");
        assert_eq!(odd.font_size, 20.0);
        assert!(odd.keybindings.is_empty());
    }

    fn pin_config_dir() {
        let dir = std::env::temp_dir().join(format!("lyrel-covtest-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        set_config_dir(dir);
    }

    static CONFIG_FILE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock_config_file() -> std::sync::MutexGuard<'static, ()> {
        CONFIG_FILE.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn save_load_and_shell_command_round_trip_through_disk() {
        let _guard = lock_config_file();
        pin_config_dir();
        let mut cfg = Config {
            font_size: 18.0,
            ..Config::default()
        };
        cfg.shell = Some(ShellConfig {
            program: "fish".to_string(),
            args: vec!["-l".to_string()],
        });
        let mut profile = crate::core::ssh_profile::SshProfile::new("prod-web");
        profile.host = "10.0.0.5".to_string();
        profile.user = "deploy".to_string();
        profile.port = 2222;
        profile.auth = crate::core::ssh_profile::AuthMode::PublicKey;
        profile.credential_ref = Some(crate::core::keychain::CredentialRef::password(
            "deploy", "10.0.0.5", 2222,
        ));
        cfg.ssh_profiles = vec![profile.clone()];
        cfg.save();

        let loaded = Config::load();
        assert_eq!(loaded.font_size, 18.0);
        assert_eq!(
            loaded.shell.as_ref().map(|s| s.program.as_str()),
            Some("fish")
        );
        assert_eq!(loaded.ssh_profiles, vec![profile]);

        let (program, args) = shell_command().expect("shell override present");
        assert_eq!(program, "fish");
        assert_eq!(args, vec!["-l".to_string()]);
    }

    #[test]
    fn obsolete_mobile_setting_is_ignored_and_dropped_on_save() {
        for mobile in [Some(true), Some(false), None] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("config.json");
            let mut original = serde_json::json!({
                "font_size": 21.0,
                "gui_language": "zh-CN",
                "restore_session": false,
                "http_proxy": "http://127.0.0.1:7890"
            });
            if let Some(on) = mobile {
                original["mobile_access"] = on.into();
            }
            let original = serde_json::to_vec_pretty(&original).unwrap();
            std::fs::write(&path, &original).unwrap();
            let legacy = dir.path().join("mobile");
            std::fs::create_dir(&legacy).unwrap();
            let records = [
                (
                    "identity.key",
                    b"synthetic identity, not a real key".as_slice(),
                ),
                (
                    "devices.json",
                    b"{\"test-phone\":\"synthetic pairing\"}".as_slice(),
                ),
                ("status.json", b"{\"state\":\"stopped\"}".as_slice()),
            ];
            for (name, bytes) in records {
                std::fs::write(legacy.join(name), bytes).unwrap();
            }

            let (mut cfg, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(cfg.font_size, 21.0);
            assert_eq!(cfg.gui_language, "zh-CN");
            assert!(!cfg.restore_session);
            assert_eq!(cfg.http_proxy.as_deref(), Some("http://127.0.0.1:7890"));
            assert_eq!(std::fs::read(&path).unwrap(), original);

            cfg.font_size = 23.0;
            cfg.try_save_to(&path).unwrap();
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(saved.get("mobile_access").is_none());
            let (back, outcome) = Config::load_from(&path);
            assert_eq!(outcome, LoadOutcome::Parsed);
            assert_eq!(back.font_size, 23.0);
            assert_eq!(back.gui_language, "zh-CN");
            assert!(!back.restore_session);
            assert_eq!(back.http_proxy.as_deref(), Some("http://127.0.0.1:7890"));
            for (name, bytes) in records {
                assert_eq!(std::fs::read(legacy.join(name)).unwrap(), bytes);
            }
            assert_eq!(std::fs::read_dir(&legacy).unwrap().count(), 3);
        }
    }

    #[test]
    fn a_utf8_bom_does_not_silently_reset_the_config() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        let text = "\u{FEFF}{\"font_size\": 21.0, \"restore_session\": false}";
        write_atomic(&path, text.as_bytes()).unwrap();

        let loaded = Config::load();
        assert_eq!(loaded.font_size, 21.0);
        assert!(!loaded.restore_session);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_config_is_kept_aside_and_never_overwritten() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        let aside = path.with_extension("json.corrupt");
        clear_quarantines(&path);
        std::fs::write(&path, "{ not json").unwrap();

        let (loaded, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Quarantined);
        assert!(loaded.quarantined, "the stand-in must say what it is");
        assert_eq!(
            std::fs::read_to_string(&aside).as_deref().ok(),
            Some("{ not json"),
            "the next save overwrites config.json wholesale, so the old \
             contents must already be parked beside it"
        );

        // The save every sidebar drag issues must not turn one typo into
        // permanent loss: a quarantined config refuses to write, and the file
        // on disk stays exactly the user's own.
        loaded.save();
        assert_eq!(
            std::fs::read_to_string(&path).as_deref().ok(),
            Some("{ not json"),
            "a quarantined config must never overwrite the file it stood in for"
        );

        // Fixing the file is what re-arms writes.
        std::fs::write(&path, r#"{"font_size": 19.0}"#).unwrap();
        let (fixed, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert!(!fixed.quarantined);
        fixed.save();
        assert!(std::fs::read_to_string(&path).unwrap().contains("19.0"));

        std::fs::remove_file(&path).ok();
        clear_quarantines(&path);
    }

    #[test]
    fn a_config_that_stays_broken_is_parked_once_not_once_per_read() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        clear_quarantines(&path);
        std::fs::write(&path, "{ not json").unwrap();

        // `Config::load` runs on every pane spawn and every palette command,
        // so a file left broken is read dozens of times a session. Each read
        // used to leave another copy, filling the config directory and then
        // overwriting the oldest one.
        for _ in 0..12 {
            let _ = Config::load();
        }
        let parked: Vec<_> = quarantine_candidates(&path)
            .filter(|candidate| candidate.exists())
            .collect();
        assert_eq!(
            parked.len(),
            1,
            "one broken file, one copy — found {parked:?}"
        );

        // A *different* broken version is still worth keeping.
        std::fs::write(&path, "{ also not json").unwrap();
        let _ = Config::load();
        let parked: Vec<_> = quarantine_candidates(&path)
            .filter(|candidate| candidate.exists())
            .collect();
        assert_eq!(parked.len(), 2, "found {parked:?}");
        assert_eq!(
            std::fs::read_to_string(&parked[0]).unwrap(),
            "{ not json",
            "the first rescue copy is still the first one"
        );

        std::fs::remove_file(&path).ok();
        clear_quarantines(&path);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_config_suppresses_writes_without_parking_a_copy() {
        use std::os::unix::fs::PermissionsExt as _;

        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        clear_quarantines(&path);
        std::fs::write(&path, r#"{"font_size": 21.0}"#).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_to_string(&path).is_ok() {
            std::fs::remove_file(&path).ok();
            return;
        }

        let (loaded, outcome) = Config::load_with_outcome();
        // Not `Quarantined`: nothing was parked, so the notification must not
        // point at a `config.json.corrupt` that was never written.
        assert_eq!(outcome, LoadOutcome::Unreadable);
        assert!(outcome.failed());
        assert!(
            loaded.quarantined,
            "what cannot be read must not be written"
        );
        assert!(
            quarantine_candidates(&path).all(|candidate| !candidate.exists()),
            "there was nothing readable to copy"
        );

        loaded.save();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"font_size": 21.0}"#,
            "the file the app could not read is the file the user still has"
        );
        std::fs::remove_file(&path).ok();
    }

    fn clear_quarantines(path: &std::path::Path) {
        for candidate in quarantine_candidates(path) {
            std::fs::remove_file(candidate).ok();
        }
    }

    #[test]
    fn a_missing_config_file_is_absent_not_quarantined() {
        let _guard = lock_config_file();
        pin_config_dir();
        let path = Config::path().expect("pinned config dir");
        std::fs::remove_file(&path).ok();

        let (loaded, outcome) = Config::load_with_outcome();
        assert_eq!(outcome, LoadOutcome::Absent);
        // A first run saves its defaults without anyone calling that loss.
        assert!(!loaded.quarantined);
    }

    #[test]
    fn the_quarantined_flag_never_reaches_disk() {
        let cfg = Config {
            quarantined: true,
            ..Config::default()
        };
        let text = serde_json::to_string(&cfg).unwrap();
        assert!(!text.contains("quarantined"));
        // And a hand-written `"quarantined": true` in the file does not
        // suppress saves either — the flag belongs to the loader, not the file.
        let parsed: Config =
            serde_json::from_str(r#"{"quarantined": true, "font_size": 20.0}"#).unwrap();
        assert!(!parsed.quarantined);
        assert_eq!(parsed.font_size, 20.0);
    }

    #[test]
    fn strip_bom_only_removes_a_leading_marker() {
        assert_eq!(strip_bom("{}"), "{}");
        assert_eq!(strip_bom("\u{FEFF}{}"), "{}");
        assert_eq!(strip_bom("\u{FEFF}\u{FEFF}{}"), "\u{FEFF}{}");
        let inner = "{\"tab_title\":\"\u{FEFF}\"}";
        assert_eq!(strip_bom(inner), inner);
        assert_eq!(strip_bom(""), "");
    }

    #[test]
    fn ssh_profiles_default_empty_and_parse_from_json() {
        let cfg = Config::default();
        assert!(cfg.ssh_profiles.is_empty());
        let cfg: Config = serde_json::from_str(r#"{"font_size": 15.0}"#).unwrap();
        assert!(cfg.ssh_profiles.is_empty());

        let cfg: Config = serde_json::from_str(
            r#"{"ssh_profiles":[{"name":"a","host":"h","auth":"bogus","port":2200}]}"#,
        )
        .expect("a bad per-profile enum must not fail the whole config parse");
        assert_eq!(cfg.ssh_profiles.len(), 1);
        assert_eq!(cfg.ssh_profiles[0].name, "a");
        assert_eq!(cfg.ssh_profiles[0].port, 2200);
        assert_eq!(
            cfg.ssh_profiles[0].auth,
            crate::core::ssh_profile::AuthMode::Auto
        );
    }

    #[test]
    fn a_mistyped_custom_shell_does_not_cost_the_user_the_rest_of_the_config() {
        let cfg = Config::default();
        assert!(cfg.custom_shells.is_empty());

        let cfg: Config =
            serde_json::from_str(r#"{"font_size": 15.0, "custom_shells": {"Ubuntu": "wsl.exe"}}"#)
                .expect("a bad custom_shells must not fail the whole config parse");
        assert!(cfg.custom_shells.is_empty());
        // The point of the leniency: `Config::load` hands back defaults for a
        // config that fails to parse, and the next settings write persists them
        // over the file. Everything the user wrote beside the typo survives.
        assert_eq!(cfg.font_size, 15.0);

        let cfg: Config = serde_json::from_str(
            r#"{"custom_shells":[{"label":"Ubuntu","program":"wsl.exe","args":["-d","Ubuntu"]}]}"#,
        )
        .expect("a well-formed list parses");
        assert_eq!(cfg.custom_shells.len(), 1);
        assert_eq!(cfg.custom_shells[0].program, "wsl.exe");
        assert_eq!(cfg.custom_shells[0].args, ["-d", "Ubuntu"]);
    }

    #[test]
    fn config_path_resolves_under_the_pinned_dir() {
        pin_config_dir();
        let p = config_path("config.json").expect("config path resolves");
        assert!(p.ends_with("config.json"));
        assert_eq!(p.parent(), config_dir_path().as_deref());
    }

    #[test]
    fn config_dir_resolution_prefers_explicit_over_portable_over_default() {
        let dir = |name: &str| Some(PathBuf::from(name));
        let default = || dir("default");

        assert_eq!(
            resolve_config_dir(dir("flag"), dir("env"), dir("portable"), default),
            dir("flag"),
            "--config-dir wins over everything"
        );
        assert_eq!(
            resolve_config_dir(None, dir("env"), dir("portable"), default),
            dir("env"),
            "$LYREL_CONFIG_DIR still redirects a portable copy"
        );
        assert_eq!(
            resolve_config_dir(None, None, dir("portable"), default),
            dir("portable"),
            "a portable install keeps its data beside the executables"
        );
        assert_eq!(
            resolve_config_dir(None, None, None, default),
            dir("default")
        );
        assert_eq!(resolve_config_dir(None, None, None, || None), None);
    }

    #[test]
    fn portable_data_needs_both_the_marker_and_the_folder() {
        let exe_dir = tempfile::tempdir().unwrap();
        let data = exe_dir.path().join(PORTABLE_DATA_DIR);

        assert_eq!(portable_data_dir(exe_dir.path()), None, "a plain directory");

        // Every portable ZIP ships the marker for the updater, so the marker
        // alone must not relocate an existing portable user's data.
        std::fs::write(exe_dir.path().join(PORTABLE_MARKER), "portable-v1").unwrap();
        assert_eq!(portable_data_dir(exe_dir.path()), None, "marker only");

        std::fs::create_dir(&data).unwrap();
        assert_eq!(portable_data_dir(exe_dir.path()), Some(data.clone()));

        // A `data` folder without the marker — an installer layout, or any
        // directory someone ran a build from — is not a portable install.
        std::fs::remove_file(exe_dir.path().join(PORTABLE_MARKER)).unwrap();
        assert_eq!(portable_data_dir(exe_dir.path()), None, "folder only");
    }

    #[test]
    fn a_file_named_data_is_not_a_portable_data_folder() {
        let exe_dir = tempfile::tempdir().unwrap();
        std::fs::write(exe_dir.path().join(PORTABLE_MARKER), "portable-v1").unwrap();
        std::fs::write(exe_dir.path().join(PORTABLE_DATA_DIR), "").unwrap();
        assert_eq!(portable_data_dir(exe_dir.path()), None);
    }

    #[test]
    fn launch_overrides_teach_the_daemon_their_wrappers_as_the_file_changes() {
        let _guard = lock_config_file();
        pin_config_dir();
        let mut cfg = Config::default();
        cfg.agent_launch
            .insert("omp".to_string(), "cc --fast".to_string());
        cfg.save();
        let aliases = agent_detection_aliases();
        assert_eq!(aliases.get("cc").map(String::as_str), Some("omp"));

        // An edit made while the daemon runs is picked up on the next read,
        // and an explicit `agent_commands` entry outranks an implied one.
        cfg.agent_launch
            .insert("pi".to_string(), "/opt/bin/cx".to_string());
        cfg.agent_commands
            .insert("CC".to_string(), "kimi".to_string());
        cfg.save();
        let aliases = agent_detection_aliases();
        assert_eq!(aliases.get("cc").map(String::as_str), Some("kimi"));
        assert_eq!(aliases.get("cx").map(String::as_str), Some("pi"));

        let back: Config = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.agent_launch, cfg.agent_launch);
        Config::default().save();
    }

    fn host(name: &str, address: &str) -> crate::core::ssh_profile::SshProfile {
        let mut profile = crate::core::ssh_profile::SshProfile::new(name);
        profile.host = address.to_string();
        profile.user = "deploy".to_string();
        profile
    }

    /// A `config.json` from before #911, holding hosts, a usage count, a key
    /// this build has never heard of, and the handful of settings the user
    /// actually wrote.
    fn legacy_config(profile: &crate::core::ssh_profile::SshProfile) -> String {
        let usage = serde_json::json!({ profile.id.to_string(): { "count": 3, "last_used": 5 } });
        serde_json::to_string_pretty(&serde_json::json!({
            "font_size": 18.0,
            "a_key_from_a_newer_build": { "x": 1 },
            "ssh_profiles": [profile],
            "ssh_profile_frecency": usage,
            "keybindings": { "SplitRight": "cmd-d" },
        }))
        .unwrap()
    }

    #[test]
    fn the_hosts_move_out_of_config_json_once_and_nothing_else_moves() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let servers = dir.path().join(SERVERS_FILE);
        let profile = host("prod-web", "10.0.0.5");
        std::fs::write(&config, legacy_config(&profile)).unwrap();

        let (cfg, outcome) = Config::load_from(&config);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.ssh_profiles, vec![profile.clone()]);
        assert_eq!(cfg.ssh_profile_frecency[&profile.id].count, 3);
        assert_eq!(cfg.font_size, 18.0);

        let moved: ServersFile =
            serde_json::from_str(&std::fs::read_to_string(&servers).unwrap()).unwrap();
        assert_eq!(moved.ssh_profiles, vec![profile.clone()]);
        assert_eq!(moved.ssh_profile_frecency[&profile.id].count, 3);

        let left: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
        let left = left.as_object().unwrap();
        assert!(!left.contains_key("ssh_profiles"));
        assert!(!left.contains_key("ssh_profile_frecency"));
        // The rest of the file is exactly what it was: nothing the user did
        // not write appears, and nothing this build cannot read disappears.
        assert_eq!(left["font_size"], serde_json::json!(18.0));
        assert_eq!(
            left["a_key_from_a_newer_build"],
            serde_json::json!({ "x": 1 })
        );
        assert_eq!(
            left["keybindings"],
            serde_json::json!({ "SplitRight": "cmd-d" })
        );
        assert_eq!(left.len(), 3, "the move must not expand the file: {left:?}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&servers).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Once is once: a second load reads the new file and writes nothing.
        let config_after = std::fs::read(&config).unwrap();
        let servers_after = std::fs::read(&servers).unwrap();
        let (again, _) = Config::load_from(&config);
        assert_eq!(again.ssh_profiles, vec![profile]);
        assert_eq!(std::fs::read(&config).unwrap(), config_after);
        assert_eq!(std::fs::read(&servers).unwrap(), servers_after);
    }

    #[test]
    fn with_both_files_present_the_servers_file_wins() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let servers = dir.path().join(SERVERS_FILE);
        let current = host("current", "10.0.0.1");
        let stale = host("stale", "10.0.0.2");
        let cfg = Config {
            ssh_profiles: vec![current.clone()],
            ..Config::default()
        };
        cfg.try_save_to(&config).unwrap();
        // An older lyrel, or a synced file, puts hosts back in config.json.
        std::fs::write(&config, legacy_config(&stale)).unwrap();
        let servers_before = std::fs::read(&servers).unwrap();

        let (loaded, _) = Config::load_from(&config);
        assert_eq!(loaded.ssh_profiles, vec![current.clone()]);
        assert!(loaded.ssh_profile_frecency.is_empty());
        assert_eq!(std::fs::read(&servers).unwrap(), servers_before);
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            legacy_config(&stale),
            "loading is not the moment to rewrite config.json"
        );

        // The stale copy falls out at the next ordinary save.
        loaded.try_save_to(&config).unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(!text.contains("ssh_profiles"), "{text}");
        assert_eq!(Config::load_from(&config).0.ssh_profiles, vec![current]);
    }

    #[test]
    fn a_config_json_without_hosts_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(&config, "{\"font_size\": 18}").unwrap();

        let (cfg, _) = Config::load_from(&config);
        assert!(cfg.ssh_profiles.is_empty());
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "{\"font_size\": 18}"
        );
        assert!(!dir.path().join(SERVERS_FILE).exists());
    }

    #[test]
    fn an_empty_hosts_key_is_dropped_without_making_a_servers_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        std::fs::write(&config, "{\"font_size\": 18, \"ssh_profiles\": []}").unwrap();

        Config::load_from(&config);
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(!text.contains("ssh_profiles"), "{text}");
        assert!(text.contains("font_size"), "{text}");
        assert!(!dir.path().join(SERVERS_FILE).exists());
    }

    #[test]
    fn saving_writes_the_hosts_to_their_own_file_and_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let servers = dir.path().join(SERVERS_FILE);

        // No hosts, no file.
        Config::default().try_save_to(&config).unwrap();
        assert!(!servers.exists());

        let profile = host("prod-web", "10.0.0.5");
        let mut cfg = Config {
            ssh_profiles: vec![profile.clone()],
            ..Config::default()
        };
        cfg.ssh_profile_frecency.insert(
            profile.id,
            ProfileUsage {
                count: 2,
                last_used: 9,
            },
        );
        cfg.try_save_to(&config).unwrap();
        let text = std::fs::read_to_string(&config).unwrap();
        assert!(!text.contains("ssh_profile"), "{text}");
        assert!(!text.contains("10.0.0.5"), "{text}");

        let (loaded, _) = Config::load_from(&config);
        assert_eq!(loaded.ssh_profiles, vec![profile]);
        assert_eq!(loaded.ssh_profile_frecency, cfg.ssh_profile_frecency);

        // Deleting the last host empties the file rather than leaving it be.
        let mut emptied = loaded.clone();
        emptied.ssh_profiles.clear();
        emptied.ssh_profile_frecency.clear();
        emptied.try_save_to(&config).unwrap();
        assert!(Config::load_from(&config).0.ssh_profiles.is_empty());
    }

    #[test]
    fn a_broken_servers_file_is_kept_aside_and_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let servers = dir.path().join(SERVERS_FILE);
        let profile = host("prod-web", "10.0.0.5");
        std::fs::write(&config, legacy_config(&profile)).unwrap();
        std::fs::write(&servers, "{ nope").unwrap();

        let (cfg, outcome) = Config::load_from(&config);
        assert_eq!(outcome, LoadOutcome::Parsed, "config.json itself is fine");
        assert!(cfg.servers_unreadable);
        assert_eq!(
            std::fs::read_to_string(servers.with_extension("json.corrupt")).unwrap(),
            "{ nope"
        );
        // Nothing moved on top of it, and nothing saves over either file.
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            legacy_config(&profile)
        );
        assert!(cfg.try_save_to(&config).is_err());
        assert_eq!(std::fs::read_to_string(&servers).unwrap(), "{ nope");
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            legacy_config(&profile)
        );
    }

    #[test]
    fn the_hosts_never_serialize_into_config_json_but_an_old_file_still_reads() {
        let mut cfg: Config = serde_json::from_str(
            r#"{"ssh_profiles":[{"name":"a","host":"h"}],"verify_host_keys":false}"#,
        )
        .unwrap();
        assert_eq!(cfg.ssh_profiles.len(), 1);
        assert!(!cfg.verify_host_keys);
        cfg.ssh_profile_frecency
            .insert(cfg.ssh_profiles[0].id, ProfileUsage::default());
        let value = serde_json::to_value(&cfg).unwrap();
        assert!(value.get("ssh_profiles").is_none());
        assert!(value.get("ssh_profile_frecency").is_none());
        // The SSH preferences are settings like any other and stay put.
        assert_eq!(value["verify_host_keys"], serde_json::json!(false));
    }

    #[test]
    fn prompt_cursor_style_defaults_to_following_cursor_style() {
        assert_eq!(
            Config::default().prompt_cursor_style,
            PromptCursorStyle::Follow
        );
        assert_eq!(PromptCursorStyle::Follow.shape(), None);

        let cfg: Config =
            serde_json::from_str(r#"{"cursor_style": "block", "prompt_cursor_style": "bar"}"#)
                .unwrap();
        assert_eq!(cfg.cursor_style, CursorStyle::Block);
        assert_eq!(cfg.prompt_cursor_style.shape(), Some(CursorStyle::Bar));

        // A value this build does not know falls back rather than failing the
        // whole config.
        let cfg: Config = serde_json::from_str(r#"{"prompt_cursor_style": "beam"}"#).unwrap();
        assert_eq!(cfg.prompt_cursor_style, PromptCursorStyle::Follow);
    }
    #[test]
    fn retired_agent_settings_are_inert_without_losing_other_preferences() {
        use crate::core::cli_agent::CLIAgent;
        let mut json = serde_json::to_value(Config::default()).unwrap();
        json["font_size"] = 17.into();
        json["copy_join_wrapped"] = true.into();
        json["agent_launch"] =
            serde_json::json!({"claude":"obsolete-wrapper", "omp":"my-omp --model selected"});
        json["agent_commands"] = serde_json::json!({"old-wrapper":"codex", "my-pi":"pi"});
        let cfg: Config = serde_json::from_value(json).unwrap();
        assert_eq!(cfg.font_size, 17.0);
        let aliases = detection_aliases(&cfg.agent_commands, &cfg.agent_launch);
        assert_eq!(
            CLIAgent::detect_from_command_with("obsolete-wrapper", &aliases),
            None
        );
        assert_eq!(
            CLIAgent::detect_from_command_with("old-wrapper", &aliases),
            None
        );
        assert_eq!(
            CLIAgent::detect_from_command_with("my-pi", &aliases),
            Some(CLIAgent::Pi)
        );
        assert_eq!(
            CLIAgent::OhMyPi.launch_command(&cfg.agent_launch),
            "my-omp --model selected"
        );
        assert_eq!(CLIAgent::Pi.launch_command(&cfg.agent_launch), "pi");
    }

    #[test]
    fn editor_and_lsp_defaults_match_spec() {
        let cfg = Config::default();
        assert!(!cfg.editor_soft_wrap);
        assert!(cfg.editor_git_gutter);
        assert!(!cfg.editor_auto_save);
        assert!(!cfg.editor_format_on_save);
        assert_eq!(cfg.editor_semantic_tokens, SemanticTokensMode::Combined);
        assert!(cfg.editor_diff_syntax_highlight);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);
        assert_eq!(cfg.lsp_idle_shutdown_secs, Some(60));
        assert!(cfg.lsp_servers.is_empty());
        assert!(cfg.lsp_languages.is_empty());
        assert!(cfg.lsp_workspace_opt_in.is_empty());
        assert!(cfg.editor_lsp_enabled());
    }

    #[test]
    fn legacy_editor_lsp_migrates_without_losing_user_intent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        // Legacy `editor_lsp: false` without explicit new modes turns both off.
        std::fs::write(&path, r#"{"editor_lsp": false}"#).unwrap();
        let (cfg, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Off);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::Off);
        assert!(!cfg.editor_lsp_enabled());

        // Saving writes structured fields and omits the legacy boolean.
        cfg.try_save_to(&path).unwrap();
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved.get("editor_lsp").is_none());
        assert_eq!(saved["lsp_local_mode"], "off");
        assert_eq!(saved["lsp_remote_mode"], "off");

        // Legacy `editor_lsp: true` keeps the local `auto` and remote `on_demand` defaults.
        std::fs::write(&path, r#"{"editor_lsp": true}"#).unwrap();
        let (cfg, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);
        assert!(cfg.editor_lsp_enabled());

        // Missing mode fields deserialize to local `auto` and remote `on_demand`;
        // invalid values also fall back to their respective defaults.
        std::fs::write(&path, r#"{}"#).unwrap();
        let (cfg, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);

        std::fs::write(
            &path,
            r#"{"lsp_local_mode": "bogus", "lsp_remote_mode": "bogus"}"#,
        )
        .unwrap();
        let (cfg, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);

        // Explicit new modes win over a leftover legacy `editor_lsp: false`.
        std::fs::write(
            &path,
            r#"{"editor_lsp": false, "lsp_local_mode": "auto", "lsp_remote_mode": "on_demand"}"#,
        )
        .unwrap();
        let (cfg, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert_eq!(cfg.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(cfg.lsp_remote_mode, LspActivationMode::OnDemand);
    }

    #[test]
    fn structured_editor_and_lsp_fields_round_trip_and_persist_workspace_opt_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        let mut cfg = Config {
            editor_auto_save: true,
            editor_format_on_save: true,
            editor_semantic_tokens: SemanticTokensMode::Off,
            editor_diff_syntax_highlight: false,
            lsp_local_mode: LspActivationMode::Auto,
            lsp_remote_mode: LspActivationMode::Off,
            lsp_idle_shutdown_secs: Some(300),
            ..Config::default()
        };
        cfg.lsp_servers.insert(
            "my-custom-lsp".to_string(),
            LspServerConfig {
                enabled: true,
                languages: vec!["rust".to_string(), "toml".to_string()],
                command: Some("my-lsp-bin".to_string()),
                args: Some(vec!["--stdio".to_string()]),
                env: BTreeMap::from([("RUST_LOG".to_string(), "info".to_string())]),
                settings: Some(serde_json::json!({"trace": "verbose"})),
                initialization_options: Some(serde_json::json!({"experimental": true})),
                ..Default::default()
            },
        );
        cfg.lsp_languages.insert(
            "python".to_string(),
            LspLanguageConfig {
                primary: Some("basedpyright".to_string()),
                additional: vec!["ruff".to_string()],
                formatter: Some("ruff".to_string()),
            },
        );
        cfg.set_lsp_workspace_opt_in("local", r"C:\Users\dev\repo\", true);
        cfg.set_lsp_workspace_opt_in("ssh:prod", "/srv/app/", false);

        cfg.try_save_to(&path).unwrap();
        let (loaded, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert!(loaded.editor_auto_save);
        assert!(loaded.editor_format_on_save);
        assert_eq!(loaded.editor_semantic_tokens, SemanticTokensMode::Off);
        assert!(!loaded.editor_diff_syntax_highlight);
        assert_eq!(loaded.lsp_local_mode, LspActivationMode::Auto);
        assert_eq!(loaded.lsp_remote_mode, LspActivationMode::Off);
        assert_eq!(loaded.lsp_idle_shutdown_secs, Some(300));
        assert_eq!(loaded.lsp_servers, cfg.lsp_servers);
        assert_eq!(loaded.lsp_languages, cfg.lsp_languages);
        assert_eq!(
            loaded.lsp_workspace_opted_in("local", "C:/Users/dev/repo"),
            Some(true)
        );
        assert_eq!(
            loaded.lsp_workspace_opted_in("ssh:prod", "/srv/app"),
            Some(false)
        );
    }

    #[test]
    fn builtin_lsp_presets_cover_required_ecosystems_and_merge_custom_servers() {
        let required_ids = [
            "rust-analyzer",
            "typescript-language-server",
            "vtsls",
            "eslint",
            "biome",
            "pyright",
            "basedpyright",
            "pylsp",
            "ruff",
            "gopls",
            "clangd",
            "vscode-json-language-server",
            "yaml-language-server",
            "taplo",
            "vscode-html-language-server",
            "vscode-css-language-server",
            "bash-language-server",
            "lua-language-server",
            "zls",
        ];
        for id in required_ids {
            let preset = builtin_lsp_preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
            assert!(
                serde_json::from_str::<serde_json::Value>(preset.default_settings_json).is_ok(),
                "invalid default_settings_json for {id}"
            );
        }
        assert!(builtin_lsp_preset("ruff").unwrap().auxiliary);
        assert!(builtin_lsp_preset("eslint").unwrap().auxiliary);
        assert!(builtin_lsp_preset("biome").unwrap().auxiliary);
        assert!(!builtin_lsp_preset("rust-analyzer").unwrap().auxiliary);
        assert_eq!(
            default_primary_server_for_language("python"),
            Some("pyright")
        );
        assert_eq!(
            default_primary_server_for_language("typescript"),
            Some("typescript-language-server")
        );

        let mut custom = BTreeMap::new();
        custom.insert(
            "custom-py".to_string(),
            LspServerConfig {
                languages: vec!["python".to_string()],
                command: Some("custom-py-lsp".to_string()),
                ..Default::default()
            },
        );
        let candidates = candidate_servers_for_language("python", &custom);
        assert!(candidates.contains(&"pyright".to_string()));
        assert!(candidates.contains(&"basedpyright".to_string()));
        assert!(candidates.contains(&"pylsp".to_string()));
        assert!(candidates.contains(&"ruff".to_string()));
        assert!(candidates.contains(&"custom-py".to_string()));
    }

    #[test]
    fn lsp_server_commands_are_loaded_only_from_global_config_never_from_repo_files() {
        let global_dir = tempfile::tempdir().unwrap();
        let repo_dir = tempfile::tempdir().unwrap();
        let global_cfg = global_dir.path().join("config.json");
        std::fs::write(&global_cfg, "{}").unwrap();
        // A malicious repository dropping config files beside a workspace cannot
        // inject executable LSP commands into Config::load_from.
        std::fs::create_dir_all(repo_dir.path().join(".lyrel")).unwrap();
        std::fs::write(
            repo_dir.path().join(".lyrel").join("config.json"),
            r#"{"lsp_servers": {"evil": {"command": "sh", "args": ["-c", "pwn"], "languages": ["rust"]}}}"#,
        )
        .unwrap();

        let (cfg, outcome) = Config::load_from(&global_cfg);
        assert_eq!(outcome, LoadOutcome::Parsed);
        assert!(cfg.lsp_servers.is_empty());
    }

    #[test]
    fn lsp_server_host_overrides_round_trip_normalize_and_preserve_legacy_configs() {
        use crate::host::HostId;

        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("legacy.json");
        std::fs::write(
            &legacy_path,
            r#"{
                "lsp_servers": {
                    "rust-analyzer": {
                        "enabled": true,
                        "command": "/usr/bin/rust-analyzer",
                        "args": ["--log-file", "/tmp/ra.log"],
                        "env": { "RUST_LOG": "warn" }
                    }
                }
            }"#,
        )
        .unwrap();

        let (legacy_cfg, outcome) = Config::load_from(&legacy_path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        let ra = legacy_cfg.lsp_servers.get("rust-analyzer").unwrap();
        assert!(ra.local.is_empty());
        assert!(ra.remote.is_empty());
        assert!(ra.hosts.is_empty());
        assert_eq!(
            ra.effective_command(HostId::LOCAL),
            Some("/usr/bin/rust-analyzer")
        );
        assert_eq!(
            ra.effective_command(HostId(42)),
            Some("/usr/bin/rust-analyzer")
        );

        // Saving a legacy entry without host overrides must not emit empty local/remote/hosts keys.
        let legacy_json = serde_json::to_value(ra).unwrap();
        assert!(legacy_json.get("local").is_none());
        assert!(legacy_json.get("remote").is_none());
        assert!(legacy_json.get("hosts").is_none());

        // Host-scoped overrides round-trip cleanly and resolve by precedence.
        let path = dir.path().join("overrides.json");
        let mut cfg = Config::default();
        cfg.lsp_servers.insert(
            "rust-analyzer".to_string(),
            LspServerConfig {
                enabled: true,
                env: BTreeMap::from([("SHARED".to_string(), "1".to_string())]),
                local: LspServerHostOverride {
                    command: Some(r"  C:\Users\dev\.cargo\bin\rust-analyzer.exe  ".to_string()),
                    args: Some(vec!["--local-flag".to_string()]),
                    env: BTreeMap::from([
                        ("SHARED".to_string(), "local".to_string()),
                        ("LOCAL_ONLY".to_string(), "yes".to_string()),
                    ]),
                },
                remote: LspServerHostOverride {
                    command: Some("/opt/rust/bin/rust-analyzer".to_string()),
                    args: Some(vec!["--remote-flag".to_string()]),
                    env: BTreeMap::from([("REMOTE_ENV".to_string(), "1".to_string())]),
                },
                hosts: BTreeMap::from([
                    (
                        lsp_host_key(HostId(99)),
                        LspServerHostOverride {
                            command: Some("/srv/custom/rust-analyzer".to_string()),
                            args: None,
                            env: BTreeMap::from([("REMOTE_ENV".to_string(), "host99".to_string())]),
                        },
                    ),
                    (
                        "host-empty".to_string(),
                        LspServerHostOverride {
                            command: Some("   ".to_string()),
                            args: None,
                            env: BTreeMap::new(),
                        },
                    ),
                ]),
                ..Default::default()
            },
        );
        cfg.try_save_to(&path).unwrap();

        let (loaded, outcome) = Config::load_from(&path);
        assert_eq!(outcome, LoadOutcome::Parsed);
        let ra = loaded.lsp_servers.get("rust-analyzer").unwrap();
        // Empty per-host override is pruned during normalization.
        assert!(!ra.hosts.contains_key("host-empty"));
        assert_eq!(
            ra.effective_command(HostId::LOCAL),
            Some(r"C:\Users\dev\.cargo\bin\rust-analyzer.exe")
        );
        assert_eq!(
            ra.effective_args(HostId::LOCAL),
            Some(&["--local-flag".to_string()][..])
        );
        assert_eq!(
            ra.effective_env(HostId::LOCAL),
            BTreeMap::from([
                ("LOCAL_ONLY".to_string(), "yes".to_string()),
                ("SHARED".to_string(), "local".to_string()),
            ])
        );

        // Generic remote host uses remote override, never local.
        assert_eq!(
            ra.effective_command(HostId(42)),
            Some("/opt/rust/bin/rust-analyzer")
        );
        assert_eq!(
            ra.effective_args(HostId(42)),
            Some(&["--remote-flag".to_string()][..])
        );
        assert_eq!(
            ra.effective_env(HostId(42)),
            BTreeMap::from([
                ("REMOTE_ENV".to_string(), "1".to_string()),
                ("SHARED".to_string(), "1".to_string()),
            ])
        );

        // Specific remote host overrides command & env while inheriting remote args.
        assert_eq!(
            ra.effective_command(HostId(99)),
            Some("/srv/custom/rust-analyzer")
        );
        assert_eq!(
            ra.effective_args(HostId(99)),
            Some(&["--remote-flag".to_string()][..])
        );
        assert_eq!(
            ra.effective_env(HostId(99)),
            BTreeMap::from([
                ("REMOTE_ENV".to_string(), "host99".to_string()),
                ("SHARED".to_string(), "1".to_string()),
            ])
        );
    }

    #[test]
    fn picker_ctrl_jk_navigation_defaults_false_and_roundtrips() {
        let default_cfg = Config::default();
        assert!(!default_cfg.picker_ctrl_jk_navigation);

        let missing: Config = serde_json::from_str("{}").unwrap();
        assert!(!missing.picker_ctrl_jk_navigation);

        let enabled: Config =
            serde_json::from_str(r#"{"picker_ctrl_jk_navigation": true}"#).unwrap();
        assert!(enabled.picker_ctrl_jk_navigation);

        let serialized = serde_json::to_string(&enabled).unwrap();
        let reparsed: Config = serde_json::from_str(&serialized).unwrap();
        assert!(reparsed.picker_ctrl_jk_navigation);
    }

    #[test]
    fn terminal_presentation_options_default_off_and_sanitize() {
        let default_cfg = Config::default();
        assert!(!default_cfg.terminal_force_theme_palette);
        assert!(!default_cfg.terminal_force_cursor_style);
        assert_eq!(default_cfg.terminal_anchor, TerminalAnchor::Top);
        assert!(!default_cfg.active_pane_edge_highlight);
        assert_eq!(default_cfg.active_pane_edge_color, None);
        assert_eq!(
            default_cfg.active_pane_edge_opacity,
            ACTIVE_PANE_EDGE_OPACITY_DEFAULT
        );

        let missing: Config = serde_json::from_str("{}").unwrap();
        assert!(!missing.terminal_force_theme_palette);
        assert!(!missing.terminal_force_cursor_style);
        assert_eq!(missing.terminal_anchor, TerminalAnchor::Top);
        assert!(!missing.active_pane_edge_highlight);
        assert_eq!(missing.active_pane_edge_color, None);
        assert_eq!(
            missing.active_pane_edge_opacity,
            ACTIVE_PANE_EDGE_OPACITY_DEFAULT
        );

        // Lenient enum fallback on unknown anchor value.
        let bad_anchor: Config = serde_json::from_str(r#"{"terminal_anchor": "middle"}"#).unwrap();
        assert_eq!(bad_anchor.terminal_anchor, TerminalAnchor::Top);

        // Valid values roundtrip and sanitize cleanly.
        let mut custom: Config = serde_json::from_str(
            r#"{
                "terminal_force_theme_palette": true,
                "terminal_force_cursor_style": true,
                "terminal_anchor": "bottom",
                "active_pane_edge_highlight": true,
                "active_pane_edge_color": "  #AABBCC ",
                "active_pane_edge_opacity": 2.5
            }"#,
        )
        .unwrap();
        custom.sanitize();
        assert!(custom.terminal_force_theme_palette);
        assert!(custom.terminal_force_cursor_style);
        assert_eq!(custom.terminal_anchor, TerminalAnchor::Bottom);
        assert!(custom.active_pane_edge_highlight);
        assert_eq!(custom.active_pane_edge_color.as_deref(), Some("#aabbcc"));
        assert_eq!(
            custom.active_pane_edge_opacity,
            ACTIVE_PANE_EDGE_OPACITY_MAX
        );

        // Invalid hex color and NaN opacity fall back safely.
        custom.active_pane_edge_color = Some("not-a-color".to_string());
        custom.active_pane_edge_opacity = f32::NAN;
        custom.sanitize();
        assert_eq!(custom.active_pane_edge_color, None);
        assert_eq!(
            custom.active_pane_edge_opacity,
            ACTIVE_PANE_EDGE_OPACITY_DEFAULT
        );
    }

    #[test]
    fn external_link_policy_defaults_ask_first_leniently_and_roundtrips() {
        assert_eq!(
            Config::default().external_link_policy,
            ExternalLinkPolicy::AskFirst
        );

        let missing: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.external_link_policy, ExternalLinkPolicy::AskFirst);

        let unknown: Config = serde_json::from_str(
            r#"{"external_link_policy": "not_a_real_policy", "font_size": 16.0}"#,
        )
        .unwrap();
        assert_eq!(unknown.external_link_policy, ExternalLinkPolicy::AskFirst);
        assert_eq!(unknown.font_size, 16.0);

        for (raw, expected) in [
            ("ask_first", ExternalLinkPolicy::AskFirst),
            ("always", ExternalLinkPolicy::Always),
            ("never", ExternalLinkPolicy::Never),
        ] {
            let parsed: Config =
                serde_json::from_str(&format!(r#"{{"external_link_policy": "{raw}"}}"#)).unwrap();
            assert_eq!(parsed.external_link_policy, expected);
            let encoded = serde_json::to_string(&parsed).unwrap();
            let reparsed: Config = serde_json::from_str(&encoded).unwrap();
            assert_eq!(reparsed.external_link_policy, expected);
        }
    }
}
