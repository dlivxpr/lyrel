//! 独立 960×700 无边框设置窗口，与 main 1:1 对齐。

use std::cell::RefCell;
use std::rc::Rc;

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
struct OpenSettingsWindow {
    opening: Option<SettingsSection>,
    open: Option<(AnyWindowHandle, Entity<SettingsView>)>,
}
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
    if !cx.has_global::<OpenSettingsWindow>() {
        cx.set_global(OpenSettingsWindow::default());
    }
    if let Some((handle, view)) = cx.global::<OpenSettingsWindow>().open.clone()
        && handle
            .update(cx, |_, window, cx| {
                view.update(cx, |v, cx| v.set_section(section, cx));
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }

    let global = cx.global_mut::<OpenSettingsWindow>();
    if global.opening.is_some() {
        global.opening = Some(section);
        return;
    }
    global.open = None;
    global.opening = Some(section);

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

    let created_view = Rc::new(RefCell::new(None));
    let created_in_window = created_view.clone();
    let opened = cx.open_window(options, move |window, cx| {
        crate::ui::theme::apply_theme(Some(window), cx);
        let window_id = window.window_handle().window_id();
        let win = cx.new(|cx| SettingsWindow::new(section, window, cx));
        created_in_window
            .borrow_mut()
            .replace(win.read(cx).view.clone());
        cx.observe_release(&win, move |_, cx| {
            if cx.has_global::<OpenSettingsWindow>() {
                let global = cx.global_mut::<OpenSettingsWindow>();
                if global
                    .open
                    .as_ref()
                    .is_some_and(|(handle, _)| handle.window_id() == window_id)
                {
                    global.open = None;
                }
            }
        })
        .detach();
        cx.new(|cx| Root::new(win, window, cx))
    });
    cx.spawn(async move |cx| match opened.await {
        Ok(handle) => {
            let view = created_view
                .borrow_mut()
                .take()
                .expect("open_window ran its build closure");
            cx.update(|cx| {
                if handle.update(cx, |_, _, _| {}).is_err() {
                    cx.global_mut::<OpenSettingsWindow>().opening = None;
                    return;
                }
                let section = cx
                    .global_mut::<OpenSettingsWindow>()
                    .opening
                    .take()
                    .unwrap_or(section);
                view.update(cx, |view, cx| view.set_section(section, cx));
                cx.global_mut::<OpenSettingsWindow>().open = Some((handle.into(), view));
            });
        }
        Err(error) => {
            log::error!("failed to open settings window: {error}");
            cx.update(|cx| cx.global_mut::<OpenSettingsWindow>().opening = None);
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, test::TestWindowExt as _};

    #[gpui_kit::test]
    async fn repeated_requests_open_one_settings_window(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_global(Config::default());
        });

        cx.update(|cx| {
            open_or_focus(SettingsSection::General, cx);
            open_or_focus(SettingsSection::About, cx);
        });
        cx.spawn(|_| async {}).await;

        let windows = cx.update(|cx| cx.windows());
        assert_eq!(windows.len(), 1);
        cx.update_window(windows[0], |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("settings-window-root").is_some());
        })
        .unwrap();

        cx.update(|cx| open_or_focus(SettingsSection::Input, cx));
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    }
}
