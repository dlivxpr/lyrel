//! External application link policy for custom URL schemes (#566).
//!
//! Standard web links (`http://`, `https://`) open through the web route.
//! Custom protocol links that launch external applications (such as
//! `vscode://`, `slack://`, `obsidian://`, `mailto:`) obey
//! [`ExternalLinkPolicy`] (`AskFirst` / `Always` / `Never`), while dangerous
//! non-app schemes (`javascript:`, `data:`, `blob:`, `about:`, `file:`) are
//! always blocked at this boundary.

use gpui_kit::{App, PromptButton, PromptLevel, Window};
use lyrel_foundation::core::config::ExternalLinkPolicy;
use lyrel_foundation::core::web::{WebRoute, classify};

use crate::config::Config;
use crate::i18n::{L10nKey, t, t_fmt};
use crate::notification_history::{Notification, NotificationWindowExt as _};

/// Where a link click originated, surfaced in the confirmation prompt so the
/// user knows which surface is asking to launch an external application.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalLinkSource {
    /// A URL clicked in a terminal pane (OSC 8 hyperlink or detected plain URL).
    Terminal,
    /// A URL clicked in a Markdown document.
    Markdown,
    /// A URL clicked in a PDF document.
    Pdf,
    /// A URL clicked in the GitHub panel or detail view.
    GitHub,
    /// A URL opened from application chrome or other UI surfaces.
    Ui,
}

impl ExternalLinkSource {
    pub fn l10n_key(self) -> L10nKey {
        match self {
            Self::Terminal => L10nKey::ExternalLinkSourceTerminal,
            Self::Markdown => L10nKey::ExternalLinkSourceMarkdown,
            Self::Pdf => L10nKey::ExternalLinkSourcePdf,
            Self::GitHub => L10nKey::ExternalLinkSourceGitHub,
            Self::Ui => L10nKey::ExternalLinkSourceUi,
        }
    }
}

/// Pure policy decision for a URL before any OS or UI side effect runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalLinkDecision {
    /// Standard `http://` or `https://` web URL with an authority.
    OpenWeb,
    /// Custom app protocol allowed immediately (`ExternalLinkPolicy::Always`).
    OpenExternal { scheme: String },
    /// Custom app protocol requiring explicit user confirmation (`AskFirst`).
    Ask { scheme: String },
    /// Custom app protocol denied by `ExternalLinkPolicy::Never`.
    Deny { scheme: String },
    /// Malformed URL or non-app scheme (`javascript:`, `data:`, `file:`, etc.)
    /// that must never be handed to the OS opener.
    Block { scheme: String },
}

/// Immediate outcome returned by [`open_external_link`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalLinkOutcome {
    /// Handed directly to the OS opener (`OpenWeb` or `Always`).
    Opened,
    /// Waiting on a confirmation prompt (`AskFirst`).
    Prompted,
    /// Refused without launching an external app (`Never` or blocked scheme).
    Blocked,
}

/// Extracts a valid RFC 3986 URL scheme (length >= 2, lowercase) if present.
/// Single-letter prefixes like Windows drive letters (`C:\...`) return `None`.
pub fn extract_scheme(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let colon = trimmed.find(':')?;
    let scheme = &trimmed[..colon];
    if scheme.len() < 2 {
        return None;
    }
    let mut bytes = scheme.bytes();
    if !bytes.next()?.is_ascii_alphabetic() {
        return None;
    }
    if !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
        return None;
    }
    Some(scheme.to_ascii_lowercase())
}

/// Evaluates how `url` from `source` should be handled under `policy`.
pub fn decide_external_link(
    url: &str,
    _source: ExternalLinkSource,
    policy: ExternalLinkPolicy,
) -> ExternalLinkDecision {
    let trimmed = url.trim();
    let Some(scheme) = extract_scheme(trimmed) else {
        return ExternalLinkDecision::Block {
            scheme: String::new(),
        };
    };
    if matches!(scheme.as_str(), "http" | "https") {
        return if classify(trimmed) == WebRoute::Load {
            ExternalLinkDecision::OpenWeb
        } else {
            ExternalLinkDecision::Block { scheme }
        };
    }
    if matches!(
        scheme.as_str(),
        "javascript" | "vbscript" | "data" | "blob" | "about" | "file"
    ) {
        return ExternalLinkDecision::Block { scheme };
    }
    match policy {
        ExternalLinkPolicy::Always => ExternalLinkDecision::OpenExternal { scheme },
        ExternalLinkPolicy::AskFirst => ExternalLinkDecision::Ask { scheme },
        ExternalLinkPolicy::Never => ExternalLinkDecision::Deny { scheme },
    }
}

/// Applies the configured `ExternalLinkPolicy` to `url` from `source`.
///
/// - `http`/`https` URLs and `Always`-permitted custom schemes call `cx.open_url`.
/// - `AskFirst` prompts the user via `window.prompt` and only calls `cx.open_url`
///   if the user explicitly confirms.
/// - `Never` and blocked schemes never call `cx.open_url` and post an info
///   notification explaining why the link was not opened.
pub fn open_external_link(
    url: &str,
    source: ExternalLinkSource,
    window: &mut Window,
    cx: &mut App,
) -> ExternalLinkOutcome {
    let policy = cx
        .try_global::<Config>()
        .map(|cfg| cfg.external_link_policy)
        .unwrap_or_default();
    let trimmed = url.trim();
    match decide_external_link(trimmed, source, policy) {
        ExternalLinkDecision::OpenWeb | ExternalLinkDecision::OpenExternal { .. } => {
            cx.open_url(trimmed);
            ExternalLinkOutcome::Opened
        }
        ExternalLinkDecision::Deny { scheme } => {
            window.notify_app(
                Notification::info(t_fmt(
                    L10nKey::ExternalLinkBlocked,
                    &[("scheme", scheme.as_str())],
                )),
                cx,
            );
            ExternalLinkOutcome::Blocked
        }
        ExternalLinkDecision::Block { scheme } => {
            let label = if scheme.is_empty() {
                "unknown"
            } else {
                scheme.as_str()
            };
            window.notify_app(
                Notification::info(t_fmt(
                    L10nKey::ExternalLinkSchemeBlocked,
                    &[("scheme", label)],
                )),
                cx,
            );
            ExternalLinkOutcome::Blocked
        }
        ExternalLinkDecision::Ask { scheme } => {
            let title = t_fmt(
                L10nKey::ExternalLinkPromptTitle,
                &[("scheme", scheme.as_str())],
            );
            let detail = t_fmt(
                L10nKey::ExternalLinkPromptDetail,
                &[("source", t(source.l10n_key())), ("url", trimmed)],
            );
            let buttons = [
                PromptButton::ok(t(L10nKey::ExternalLinkPromptOpen)),
                PromptButton::cancel(t(L10nKey::Cancel)),
            ];
            let answer = window.prompt(PromptLevel::Warning, &title, Some(&detail), &buttons, cx);
            let owned_url = trimmed.to_string();
            cx.spawn(async move |cx| {
                if matches!(answer.await, Ok(0)) {
                    cx.update(|cx| cx.open_url(&owned_url));
                }
            })
            .detach();
            ExternalLinkOutcome::Prompted
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{AppContext as _, Context, Render, TestAppContext, VisualTestContext, div};

    struct EmptyView;

    impl Render for EmptyView {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            div()
        }
    }

    #[test]
    fn decision_respects_scheme_and_policy() {
        for policy in [
            ExternalLinkPolicy::AskFirst,
            ExternalLinkPolicy::Always,
            ExternalLinkPolicy::Never,
        ] {
            assert_eq!(
                decide_external_link(
                    "https://example.com/a",
                    ExternalLinkSource::Terminal,
                    policy
                ),
                ExternalLinkDecision::OpenWeb
            );
            assert_eq!(
                decide_external_link(
                    "http://localhost:3000",
                    ExternalLinkSource::Markdown,
                    policy
                ),
                ExternalLinkDecision::OpenWeb
            );
            for dangerous in [
                "javascript:alert(1)",
                "data:text/html,hi",
                "blob:https://example.com/1",
                "about:blank",
                "file:///etc/passwd",
                "C:\\Windows\\system32\\cmd.exe",
                "vscode://bad\nnewline",
                "http://",
            ] {
                assert!(
                    matches!(
                        decide_external_link(dangerous, ExternalLinkSource::Terminal, policy),
                        ExternalLinkDecision::Block { .. }
                    ),
                    "expected {dangerous} to be blocked under {policy:?}"
                );
            }
        }

        for url in [
            "vscode://file/src/main.rs:10",
            "slack://channel?team=T1&id=C2",
            "mailto:alice@example.com",
            "cursor://file/README.md",
            "obsidian://open?vault=notes",
        ] {
            assert!(matches!(
                decide_external_link(
                    url,
                    ExternalLinkSource::Terminal,
                    ExternalLinkPolicy::AskFirst
                ),
                ExternalLinkDecision::Ask { .. }
            ));
            assert!(matches!(
                decide_external_link(
                    url,
                    ExternalLinkSource::Markdown,
                    ExternalLinkPolicy::Always
                ),
                ExternalLinkDecision::OpenExternal { .. }
            ));
            assert!(matches!(
                decide_external_link(url, ExternalLinkSource::Pdf, ExternalLinkPolicy::Never),
                ExternalLinkDecision::Deny { .. }
            ));
        }
    }

    #[gpui_kit::test]
    fn ask_first_prompts_and_opens_only_when_confirmed(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let cfg = Config(lyrel_foundation::core::config::Config {
                external_link_policy: ExternalLinkPolicy::AskFirst,
                ..Default::default()
            });
            cx.set_global(cfg);
        });
        let (_view, cx) = cx.add_window_view(|_, _| EmptyView);

        // Cancel leaves opened_url empty.
        let outcome = cx.update(|window, cx| {
            open_external_link(
                "vscode://file/a.rs",
                ExternalLinkSource::Terminal,
                window,
                cx,
            )
        });
        assert_eq!(outcome, ExternalLinkOutcome::Prompted);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(t(L10nKey::Cancel));
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);

        // Confirm opens the custom protocol URL.
        let outcome = cx.update(|window, cx| {
            open_external_link(
                "vscode://file/b.rs",
                ExternalLinkSource::Terminal,
                window,
                cx,
            )
        });
        assert_eq!(outcome, ExternalLinkOutcome::Prompted);
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(t(L10nKey::ExternalLinkPromptOpen));
        cx.run_until_parked();
        assert_eq!(cx.opened_url().as_deref(), Some("vscode://file/b.rs"));
    }

    #[gpui_kit::test]
    fn always_opens_without_prompt_and_never_blocks_without_opening(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (_view, cx) = cx.add_window_view(|window, cx| {
            let inner = cx.new(|_| EmptyView);
            gpui_kit::component::Root::new(inner, window, cx)
        });

        // Always opens immediately without prompting.
        cx.update(|_window, cx| {
            let cfg = Config(lyrel_foundation::core::config::Config {
                external_link_policy: ExternalLinkPolicy::Always,
                ..Default::default()
            });
            cx.set_global(cfg);
        });
        let outcome = cx.update(|window, cx| {
            open_external_link("slack://open", ExternalLinkSource::Markdown, window, cx)
        });
        assert_eq!(outcome, ExternalLinkOutcome::Opened);
        assert!(!cx.has_pending_prompt());
        assert_eq!(cx.opened_url().as_deref(), Some("slack://open"));

        // Never blocks without prompting or changing opened_url.
        cx.update(|_window, cx| {
            let cfg = Config(lyrel_foundation::core::config::Config {
                external_link_policy: ExternalLinkPolicy::Never,
                ..Default::default()
            });
            cx.set_global(cfg);
        });
        let outcome = cx.update(|window, cx| {
            open_external_link(
                "obsidian://open?vault=work",
                ExternalLinkSource::Pdf,
                window,
                cx,
            )
        });
        assert_eq!(outcome, ExternalLinkOutcome::Blocked);
        assert!(!cx.has_pending_prompt());
        assert_eq!(cx.opened_url().as_deref(), Some("slack://open"));

        // Verify VisualTestContext type is used cleanly without unused import.
        let _: fn(&mut VisualTestContext) = |_| {};
    }
}
