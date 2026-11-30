//! The desktop document and code workbench: `EditorPanelState` (emitting
//! typed panel events), buffer/save lifecycles, every document format view,
//! the Markdown workbench host providers, the offline draw.io WebView
//! surfaces and the LSP client.
//!
//! Desktop-only (Windows/macOS) and free of terminal code: the crate talks to
//! the window shell exclusively through typed event emissions, and never
//! imports `lyrel-terminal` or the root `lyrel` package.

#![cfg(any(target_os = "macos", target_os = "windows"))]

pub mod code_editor;
pub mod editor_session;
pub mod highlighter;
pub mod instant_nav;
pub mod lsp;

fn load_binding<A: gpui_kit::Action>(
    keys: &str,
    action: A,
    context: Option<&str>,
    cx: &gpui_kit::App,
) -> gpui_kit::KeyBinding {
    let predicate = context.map(|context| {
        gpui_kit::KeyBindingContextPredicate::parse(context)
            .expect("the keybinding context is valid")
            .into()
    });
    gpui_kit::KeyBinding::load(keys, Box::new(action), predicate, false, None, cx)
        .expect("the keybinding was validated")
}

/// Default code-editor action bindings shared between standalone workbench
/// initialization and the desktop keymap's fixed bindings so keystrokes and
/// contexts stay defined in a single place.
pub fn default_editor_action_bindings(cx: &gpui_kit::App) -> Vec<gpui_kit::KeyBinding> {
    let search_replace = Some("SearchPanel || (Input && mode == editor)");
    vec![
        load_binding(
            "secondary-k secondary-i",
            gpui_kit::component::input::ShowHover,
            Some("Input && mode == editor"),
            cx,
        ),
        load_binding(
            "secondary-shift-1",
            gpui_kit::component::input::ReplaceNext,
            search_replace,
            cx,
        ),
        load_binding(
            "secondary-alt-enter",
            gpui_kit::component::input::ReplaceAll,
            search_replace,
            cx,
        ),
    ]
}

/// Registers default workbench editor keybindings (LSP popups and built-in
/// editor actions).
pub fn init(cx: &mut gpui_kit::App) {
    lsp::popups::init(cx);
    cx.bind_keys(default_editor_action_bindings(cx));
}
