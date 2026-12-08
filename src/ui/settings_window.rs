//! 独立 960×700 无边框设置窗口，与 main 1:1 对齐。

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Root, Sizable as _, TitleBar, h_flex};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, FocusHandle, Focusable, Global,
    KeyDownEvent, Render, TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowOptions,
    div, prelude::*, px, size,
};
use lyrel_ui_base::actions::{CloseActiveTab, CloseWindow};
use lyrel_ui_base::config::Config;
use lyrel_ui_base::i18n::{L10nKey, t};

use crate::ui::settings::{SettingsSection, SettingsView};

const DEFAULT_SIZE: (f32, f32) = (960., 700.);
const MIN_SIZE: (f32, f32) = (720., 480.);

#[derive(Default)]
struct OpenSettingsWindow(Option<(AnyWindowHandle, Entity<SettingsView>)>);
impl Global for OpenSettingsWindow {}

pub(crate) struct SettingsWindow {
    focus: FocusHandle,
    view: Entity<SettingsView>,
}

impl SettingsWindow {
    fn new(section: SettingsSection, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let view = cx.new(|cx| SettingsView::new_in_window(section, window, cx));
        Self {
            focus: cx.focus_handle(),
            view,
        }
    }
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(px(cx.global::<Config>().ui_font_size));
        let theme = cx.theme();
        let close_btn = Button::new("settings-window-close")
            .ghost()
            .xsmall()
            .icon(
                Icon::empty()
                    .path("icons/settings/close.svg")
                    .size(px(14.))
                    .text_color(theme.muted_foreground),
            )
            .accessibility_label(t(L10nKey::TabContextCloseTab))
            .on_click(|_, window, _| {
                window.remove_window();
            });

        let drag_bar = crate::ui::window_chrome::window_move_gesture(
            h_flex().id("settings-window-drag-bar").flex_1().h(px(36.)),
            "settings-window-drag-bar",
            window,
            cx,
        );

        div()
            .id("settings-window-root")
            .test_support()
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(crate::ui::theme::overlay_background(cx))
            .on_action(|_: &CloseActiveTab, window, _| window.remove_window())
            .on_action(|_: &CloseWindow, window, _| window.remove_window())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                } else if (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                    && event.keystroke.key.eq_ignore_ascii_case("f")
                {
                    this.view.update(cx, |v, cx| v.focus_search(window, cx));
                    cx.stop_propagation();
                }
            }))
            .child(self.view.clone())
            .child(
                h_flex()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(36.))
                    .pr_2()
                    .items_center()
                    .justify_between()
                    .child(drag_bar)
                    .child(div().occlude().child(close_btn)),
            )
    }
}

pub(crate) fn open_or_focus(section: SettingsSection, cx: &mut App) {
    if let Some((handle, view)) = cx
        .try_global::<OpenSettingsWindow>()
        .and_then(|g| g.0.clone())
        && handle
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.set_section(section, cx));
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(DEFAULT_SIZE.0), px(DEFAULT_SIZE.1)),
            cx,
        ))),
        app_id: Some("io.github.dlivxpr.lyrel".to_owned()),
        titlebar: Some(TitlebarOptions {
            title: Some(t(L10nKey::SettingsWindowTitle).into()),
            traffic_light_position: Some(crate::ui::window_chrome::traffic_light_position()),
            ..TitleBar::title_bar_options()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: crate::ui::theme::background_appearance(cx),
        window_min_size: Some(size(px(MIN_SIZE.0), px(MIN_SIZE.1))),
        ..Default::default()
    };

    let mut created_view: Option<Entity<SettingsView>> = None;
    if let Ok(handle) = cx.open_window(options, |window, cx| {
        crate::ui::theme::apply_theme(Some(window), cx);
        let win = cx.new(|cx| SettingsWindow::new(section, window, cx));
        created_view = Some(win.read(cx).view.clone());
        cx.observe_release(&win, |_, cx| {
            if cx.has_global::<OpenSettingsWindow>() {
                cx.global_mut::<OpenSettingsWindow>().0 = None;
            }
        })
        .detach();
        cx.new(|cx| Root::new(win, window, cx))
    }) && let Some(view) = created_view
    {
        cx.set_global(OpenSettingsWindow(Some((handle.into(), view))));
    }
}
