//! Empty-state Home screen (`lyrel▌` + 5 interactive shortcut rows) matching `main` 1:1.

use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::{App, Keystroke, MouseButton, TestSupportExt as _, div, prelude::*, px, rems};

use lyrel_ui_base::actions::{
    NewTab, OpenSettings, ReopenClosedTab, TogglePalette, ToggleSwitcher,
};
use lyrel_ui_base::i18n::{L10nKey, t, t_fmt, t_plural};

const HOME_SHORTCUTS: [&str; 5] = [
    "NewTab",
    "ReopenClosedTab",
    "ToggleSwitcher",
    "TogglePalette",
    "OpenSettings",
];

const HOME_LIST_W: f32 = 340.;
const HOME_ROW_H: f32 = 28.;
const HOME_ROW_PAD: f32 = 10.;
const TEXT_REM: f32 = 14. / 16.;

const DAY: u64 = 86_400;
const WEEK: u64 = 7 * DAY;
const MONTH: u64 = 31_536_000 / 12;
const YEAR: u64 = 365 * DAY;

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn relative_time(now: u64, then: u64) -> String {
    if then == 0 || then >= now {
        return t(L10nKey::HomeTimeJustNow).to_string();
    }
    let secs = now - then;
    match secs {
        s if s < 60 => t(L10nKey::HomeTimeJustNow).to_string(),
        s if s < 3_600 => t_plural(L10nKey::HomeTimeMinutesAgo, (s / 60) as usize, &[]),
        s if s < 7_200 => t(L10nKey::HomeTimeHourAgo).to_string(),
        s if s < DAY => t_plural(L10nKey::HomeTimeHoursAgo, (s / 3_600) as usize, &[]),
        s if s < 2 * DAY => t(L10nKey::HomeTimeYesterday).to_string(),
        s if s < WEEK => t_plural(L10nKey::HomeTimeDaysAgo, (s / DAY) as usize, &[]),
        s if s < MONTH => t_plural(L10nKey::HomeTimeWeeksAgo, (s / WEEK) as usize, &[]),
        s if s < YEAR => t_plural(L10nKey::HomeTimeMonthsAgo, (s / MONTH) as usize, &[]),
        _ => t(L10nKey::HomeTimeOverYearAgo).to_string(),
    }
}

pub(crate) fn key_stroke(action: &str, cx: &App) -> Option<Keystroke> {
    if !cx.has_global::<lyrel_ui_base::config::Config>() {
        return None;
    }
    let spec = crate::ui::keymap::effective_key(action, cx)?;
    let first = spec.split_whitespace().next()?;
    Keystroke::parse_with_os(first, cx.platform_info().os).ok()
}

pub(crate) fn key_tokens(action: &str, cx: &App) -> Option<Vec<String>> {
    if !cx.has_global::<lyrel_ui_base::config::Config>() {
        return None;
    }
    let spec = crate::ui::keymap::effective_key(action, cx)?;
    let first = spec.split_whitespace().next()?;
    Some(crate::ui::keymap::key_tokens(first))
}

#[allow(dead_code)]
pub(crate) fn key_hint(action: &str, cx: &App) -> Option<String> {
    Some(Kbd::format(&key_stroke(action, cx)?))
}

pub(crate) fn render_key_caps(tokens: &[String], cx: &App) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let mut row = h_flex().flex_none().items_center().gap_1();
    for tok in tokens {
        row = row.child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded_sm()
                .bg(theme.muted.opacity(0.65))
                .border_1()
                .border_color(theme.border.opacity(0.6))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(tok.clone()),
        );
    }
    row.into_any_element()
}

fn home_shortcut_label(action: &str, closed: Option<&str>) -> String {
    let label = match action {
        "NewTab" => t(L10nKey::HomeNewTab),
        "ReopenClosedTab" => t(L10nKey::HomeReopenClosedTab),
        "ToggleSwitcher" => t(L10nKey::HomeSwitchWorkspace),
        "TogglePalette" => t(L10nKey::HomeSearchEverywhere),
        "OpenSettings" => t(L10nKey::HomeSettings),
        _ => action,
    };
    if action == "ReopenClosedTab"
        && let Some(name) = closed
    {
        let clamped: String = if name.chars().count() > 20 {
            format!("{}…", name.chars().take(19).collect::<String>())
        } else {
            name.to_string()
        };
        return t_fmt(L10nKey::HomeReopenNamed, &[("name", clamped.as_str())]);
    }
    label.to_string()
}

pub(crate) fn render_home_screen(
    font_family: &str,
    cursor_on: bool,
    closed_hint: Option<&str>,
    cx: &App,
) -> gpui_kit::AnyElement {
    let theme = cx.theme();
    let (muted, foreground, accent) = (theme.muted_foreground, theme.foreground, theme.primary);
    let hover: gpui_kit::Hsla = cx
        .try_global::<lyrel_ui_base::presets::Surfaces>()
        .map(|s| gpui_kit::rgb(s.window.hover).into())
        .unwrap_or_else(|| theme.muted.opacity(0.6));

    let logo = h_flex()
        .font_family(font_family.to_owned())
        .text_size(rems(3.))
        .line_height(rems(3.5))
        .text_color(muted)
        .child("lyrel")
        .child(
            div()
                .text_color(accent)
                .when(!cursor_on, |cursor| cursor.invisible())
                .child("▌"),
        );

    let mut list = v_flex()
        .gap(px(2.))
        .w(px(HOME_LIST_W))
        .text_size(rems(TEXT_REM))
        .text_color(muted);

    for action in HOME_SHORTCUTS {
        if action == "ReopenClosedTab" && closed_hint.is_none() {
            continue;
        }
        let label = home_shortcut_label(action, closed_hint);
        let tokens = key_tokens(action, cx);
        let action_name = action;
        let primary = matches!(action, "NewTab" | "ReopenClosedTab");
        list = list.child(
            h_flex()
                .id(gpui_kit::SharedString::from(format!(
                    "home-action-{action}"
                )))
                .test_support()
                .w_full()
                .h(px(HOME_ROW_H))
                .px(px(HOME_ROW_PAD))
                .rounded(px(6.))
                .items_center()
                .justify_between()
                .cursor_pointer()
                .when(primary, |r| r.text_color(foreground))
                .hover(move |s| s.bg(hover).text_color(foreground))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| match action_name {
                    "NewTab" => window.dispatch_action(Box::new(NewTab), cx),
                    "ReopenClosedTab" => window.dispatch_action(Box::new(ReopenClosedTab), cx),
                    "ToggleSwitcher" => window.dispatch_action(Box::new(ToggleSwitcher), cx),
                    "TogglePalette" => window.dispatch_action(Box::new(TogglePalette), cx),
                    "OpenSettings" => window.dispatch_action(Box::new(OpenSettings), cx),
                    _ => {}
                })
                .child(div().flex_1().min_w_0().truncate().child(label))
                .when_some(tokens, |row, toks| row.child(render_key_caps(&toks, cx))),
        );
    }

    v_flex()
        .id("home-empty-screen")
        .test_support()
        .size_full()
        .items_center()
        .justify_center()
        .gap_8()
        .on_key_down(|event: &gpui_kit::KeyDownEvent, window, cx| {
            if event.keystroke.key == "enter"
                && !event.keystroke.modifiers.control
                && !event.keystroke.modifiers.alt
                && !event.keystroke.modifiers.platform
            {
                window.dispatch_action(Box::new(NewTab), cx);
                cx.stop_propagation();
            }
        })
        .child(logo)
        .child(list)
        .into_any_element()
}
