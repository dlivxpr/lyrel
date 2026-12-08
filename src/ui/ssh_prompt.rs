//! Interactive SSH Host Key verification, encrypted key Passphrase, Password,
//! and `keyboard-interactive` (2FA/OTP) modal overlay.
//!
//! Backed by `lyrel_host::ssh_verify::{SshAuthPrompt, SshAuthAnswer, VerifiedSshResult}`
//! and `crate::core::keychain::CredentialStore`.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, MouseButton, SharedString,
    Window, div, prelude::*, px,
};
use lyrel_foundation::core::keychain::key_account_from_contents;
use lyrel_host::ssh_verify::{SshAuthAnswer, SshAuthPrompt, VerifiedSshResult};

use crate::core::keychain::CredentialStore;

/// Active interactive SSH authentication / host-key confirmation modal.
pub(crate) struct SshPromptModal {
    prompt: SshAuthPrompt,
    reply_tx: Option<smol::channel::Sender<SshAuthAnswer>>,
    inputs: Vec<Entity<InputState>>,
    remember: bool,
    validation_error: Option<String>,
}

impl SshPromptModal {
    pub(crate) fn new<T: 'static>(
        prompt: SshAuthPrompt,
        reply_tx: smol::channel::Sender<SshAuthAnswer>,
        window: &mut Window,
        cx: &mut Context<T>,
    ) -> Self {
        let mut inputs = Vec::new();
        let remember = matches!(
            prompt,
            SshAuthPrompt::HostKeyUnknown { .. }
                | SshAuthPrompt::HostKeyChanged { .. }
                | SshAuthPrompt::KeyPassphrase { .. }
                | SshAuthPrompt::Password { .. }
        );
        match &prompt {
            SshAuthPrompt::HostKeyUnknown { .. } => {}
            SshAuthPrompt::HostKeyChanged { .. } => {
                let confirm_input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder("Type yes to replace stored host key")
                });
                inputs.push(confirm_input);
            }
            SshAuthPrompt::KeyPassphrase { .. } => {
                let pass_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Enter private key passphrase")
                        .masked(true)
                });
                inputs.push(pass_input);
            }
            SshAuthPrompt::Password { .. } => {
                let pw_input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Enter SSH password")
                        .masked(true)
                });
                inputs.push(pw_input);
            }
            SshAuthPrompt::KeyboardInteractive { prompts, .. } => {
                for row in prompts {
                    let placeholder = if row.prompt.trim().is_empty() {
                        "Verification response".to_string()
                    } else {
                        row.prompt.trim().trim_end_matches(':').to_string()
                    };
                    let masked = !row.echo;
                    let inp = cx.new(|cx| {
                        let state = InputState::new(window, cx).placeholder(placeholder);
                        if masked { state.masked(true) } else { state }
                    });
                    inputs.push(inp);
                }
            }
        }
        if let Some(first) = inputs.first() {
            first.update(cx, |inp, cx| inp.focus(window, cx));
        }
        Self {
            prompt,
            reply_tx: Some(reply_tx),
            inputs,
            remember,
            validation_error: None,
        }
    }

    pub(crate) fn prompt(&self) -> &SshAuthPrompt {
        &self.prompt
    }

    pub(crate) fn remember(&self) -> bool {
        self.remember
    }

    pub(crate) fn toggle_remember(&mut self) {
        self.remember = !self.remember;
    }

    pub(crate) fn first_input(&self) -> Option<&Entity<InputState>> {
        self.inputs.first()
    }

    pub(crate) fn can_submit(&self, cx: &App) -> bool {
        match &self.prompt {
            SshAuthPrompt::HostKeyUnknown { .. } => true,
            SshAuthPrompt::HostKeyChanged { .. } => self
                .inputs
                .first()
                .map(|inp| inp.read(cx).value().trim().eq_ignore_ascii_case("yes"))
                .unwrap_or(false),
            SshAuthPrompt::KeyPassphrase { .. } | SshAuthPrompt::Password { .. } => self
                .inputs
                .first()
                .map(|inp| !inp.read(cx).value().is_empty())
                .unwrap_or(false),
            SshAuthPrompt::KeyboardInteractive { .. } => true,
        }
    }

    /// Attempts to submit the modal's answer. Returns `true` if accepted and sent.
    pub(crate) fn submit(&mut self, cx: &App) -> bool {
        let answer = match &self.prompt {
            SshAuthPrompt::HostKeyUnknown { .. } => SshAuthAnswer::AcceptHostKey {
                remember: self.remember,
            },
            SshAuthPrompt::HostKeyChanged { .. } => {
                let typed = self
                    .inputs
                    .first()
                    .map(|inp| inp.read(cx).value().trim().to_string())
                    .unwrap_or_default();
                if !typed.eq_ignore_ascii_case("yes") {
                    self.validation_error =
                        Some("Type \"yes\" to confirm replacing the changed host key.".into());
                    return false;
                }
                SshAuthAnswer::AcceptHostKey {
                    remember: self.remember,
                }
            }
            SshAuthPrompt::KeyPassphrase { .. } | SshAuthPrompt::Password { .. } => {
                let value = self
                    .inputs
                    .first()
                    .map(|inp| inp.read(cx).value().to_string())
                    .unwrap_or_default();
                if value.is_empty() {
                    self.validation_error = Some("Value cannot be empty.".into());
                    return false;
                }
                SshAuthAnswer::Secret {
                    value,
                    remember: self.remember,
                }
            }
            SshAuthPrompt::KeyboardInteractive { .. } => {
                let answers = self
                    .inputs
                    .iter()
                    .map(|inp| inp.read(cx).value().to_string())
                    .collect();
                SshAuthAnswer::KeyboardInteractive { answers }
            }
        };
        self.validation_error = None;
        if let Some(tx) = self.reply_tx.take() {
            let _ = tx.try_send(answer);
        }
        true
    }

    /// Cancels the SSH handshake cleanly.
    pub(crate) fn cancel(&mut self) {
        if let Some(tx) = self.reply_tx.take() {
            let _ = tx.try_send(SshAuthAnswer::Cancel);
        }
    }

    pub(crate) fn render(
        &self,
        cx: &App,
        on_submit: impl Fn(&mut Window, &mut App) + 'static,
        on_cancel: impl Fn(&mut Window, &mut App) + 'static,
        on_toggle_remember: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let theme = cx.theme();
        let on_submit = Rc::new(on_submit);
        let on_cancel = Rc::new(on_cancel);
        let on_toggle_remember = Rc::new(on_toggle_remember);

        let is_danger = matches!(self.prompt, SshAuthPrompt::HostKeyChanged { .. });
        let can_submit = self.can_submit(cx);

        let (title, subtitle, primary_label): (String, String, String) = match &self.prompt {
            SshAuthPrompt::HostKeyUnknown {
                host,
                port,
                previously_known_as,
                ..
            } => {
                let sub = if let Some(prev) = previously_known_as {
                    format!(
                        "{host}:{port} presented a new key algorithm (previously known under {prev})."
                    )
                } else {
                    format!(
                        "The authenticity of host {host}:{port} cannot be established."
                    )
                };
                ("Verify SSH Host Key".into(), sub, "Trust & Connect".into())
            }
            SshAuthPrompt::HostKeyChanged { host, port, .. } => (
                "WARNING: Remote Host Identification Has Changed!".into(),
                format!(
                    "The host key for {host}:{port} differs from the one stored in known_hosts. Someone could be intercepting this connection, or the server was reinstalled."
                ),
                "Replace Key & Connect".into(),
            ),
            SshAuthPrompt::KeyPassphrase { key_path, rejected } => (
                "Unlock Encrypted SSH Private Key".into(),
                if *rejected {
                    format!(
                        "Passphrase rejected for {}. Please try again.",
                        key_path.display()
                    )
                } else {
                    format!("Enter passphrase for {}.", key_path.display())
                },
                "Unlock".into(),
            ),
            SshAuthPrompt::Password {
                user,
                host,
                port,
                rejected,
            } => (
                "SSH Password Authentication".into(),
                if *rejected {
                    format!("Password rejected for {user}@{host}:{port}. Please try again.")
                } else {
                    format!("Authenticate as {user}@{host}:{port}.")
                },
                "Authenticate".into(),
            ),
            SshAuthPrompt::KeyboardInteractive {
                name, instructions, ..
            } => {
                let title = if name.trim().is_empty() {
                    "SSH Interactive Verification (2FA)".to_string()
                } else {
                    name.trim().to_string()
                };
                let sub = if instructions.trim().is_empty() {
                    "Respond to the server authentication challenge below.".to_string()
                } else {
                    instructions.trim().to_string()
                };
                (title, sub, "Submit".into())
            }
        };

        let mut body = v_flex().w_full().gap_2p5();

        match &self.prompt {
            SshAuthPrompt::HostKeyUnknown {
                algorithm,
                fingerprint,
                ..
            } => {
                body = body.child(
                    v_flex()
                        .w_full()
                        .p_2p5()
                        .gap_1()
                        .rounded_md()
                        .bg(theme.muted.opacity(0.45))
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child("Algorithm:"),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(algorithm.clone()),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_0p5()
                                .text_xs()
                                .child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child("SHA-256 Fingerprint:"),
                                )
                                .child(
                                    div()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.accent)
                                        .child(fingerprint.clone()),
                                ),
                        ),
                );
            }
            SshAuthPrompt::HostKeyChanged {
                algorithm,
                fingerprint,
                old_fingerprint,
                ..
            } => {
                body = body
                    .child(
                        v_flex()
                            .w_full()
                            .p_2p5()
                            .gap_1p5()
                            .rounded_md()
                            .bg(theme.danger.opacity(0.1))
                            .border_1()
                            .border_color(theme.danger.opacity(0.5))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("Algorithm: {algorithm}")),
                            )
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(theme.muted_foreground)
                                            .child("Expected (stored in known_hosts):"),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.foreground)
                                            .child(old_fingerprint.clone()),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .gap_0p5()
                                    .text_xs()
                                    .child(
                                        div()
                                            .text_color(theme.danger)
                                            .font_weight(FontWeight::MEDIUM)
                                            .child("Received (server presented):"),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.danger)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(fingerprint.clone()),
                                    ),
                            ),
                    )
                    .when_some(self.inputs.first(), |col, inp| {
                        col.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child("Type \"yes\" to replace the stored host key and continue:"),
                                )
                                .child(Input::new(inp).small()),
                        )
                    });
            }
            SshAuthPrompt::KeyPassphrase { .. } | SshAuthPrompt::Password { .. } => {
                if let Some(inp) = self.inputs.first() {
                    body = body.child(Input::new(inp).small());
                }
            }
            SshAuthPrompt::KeyboardInteractive { prompts, .. } => {
                for (ix, row) in prompts.iter().enumerate() {
                    if let Some(inp) = self.inputs.get(ix) {
                        body = body.child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(row.prompt.clone()),
                                )
                                .child(Input::new(inp).small()),
                        );
                    }
                }
            }
        }

        let remember_label: Option<&'static str> = match &self.prompt {
            SshAuthPrompt::HostKeyUnknown { .. } => Some("Save fingerprint to known_hosts"),
            SshAuthPrompt::HostKeyChanged { .. } => Some("Update known_hosts entry"),
            SshAuthPrompt::KeyPassphrase { .. } => Some("Remember passphrase in OS Keychain"),
            SshAuthPrompt::Password { .. } => Some("Remember password in OS Keychain"),
            SshAuthPrompt::KeyboardInteractive { .. } => None,
        };

        if let Some(label) = remember_label {
            let cb_rem = on_toggle_remember.clone();
            let checked = self.remember;
            body = body.child(
                h_flex()
                    .id("ssh-prompt-remember")
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        cx.stop_propagation();
                        cb_rem(window, cx);
                    })
                    .child(
                        div()
                            .size(px(14.))
                            .rounded(px(3.))
                            .border_1()
                            .border_color(if checked { theme.accent } else { theme.border })
                            .bg(if checked {
                                theme.accent
                            } else {
                                theme.background
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(checked, |b| {
                                b.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.accent_foreground)
                                        .child("✓"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(label),
                    ),
            );
        }

        if let Some(err) = &self.validation_error {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        }

        let cb_cancel = on_cancel.clone();
        let cb_submit = on_submit.clone();

        div()
            .id("ssh-prompt-backdrop")
            .absolute()
            .inset_0()
            .bg(theme.background.opacity(0.62))
            .flex()
            .items_center()
            .justify_center()
            // Backdrop click intentionally does NOT dismiss security prompts.
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                v_flex()
                    .id("ssh-prompt-modal")
                    .w(px(460.))
                    .max_w(px(520.))
                    .p_4()
                    .gap_3()
                    .rounded_lg()
                    .bg(theme.popover)
                    .border_1()
                    .border_color(if is_danger {
                        theme.danger
                    } else {
                        theme.border
                    })
                    .shadow_lg()
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Icon::empty()
                                            .path(if is_danger {
                                                "icons/alert-triangle.svg"
                                            } else {
                                                "icons/terminal.svg"
                                            })
                                            .size_4()
                                            .text_color(if is_danger {
                                                theme.danger
                                            } else {
                                                theme.accent
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if is_danger {
                                                theme.danger
                                            } else {
                                                theme.foreground
                                            })
                                            .child(SharedString::from(title)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(subtitle),
                    )
                    .child(body)
                    .child(
                        h_flex()
                            .w_full()
                            .pt_1()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("ssh-prompt-cancel")
                                    .ghost()
                                    .small()
                                    .label("Cancel")
                                    .on_click(move |_, window, cx| {
                                        cb_cancel(window, cx);
                                    }),
                            )
                            .child(
                                Button::new("ssh-prompt-submit")
                                    .map(|b| if is_danger { b.danger() } else { b.primary() })
                                    .small()
                                    .disabled(!can_submit)
                                    .label(primary_label)
                                    .on_click(move |_, window, cx| {
                                        cb_submit(window, cx);
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }
}

/// Persists or evicts remembered SSH credentials in the OS Keychain after verification.
pub(crate) fn apply_verified_credentials(
    verified: &VerifiedSshResult,
    store: &dyn CredentialStore,
) {
    if let Some((user, host, port)) = &verified.delete_password {
        let _ = store.delete_password(user, host, *port);
    }
    if let Some((user, host, port, secret)) = &verified.remember_password {
        let _ = store.set_password(user, host, *port, secret);
    }
    if let Some(key_path) = &verified.delete_passphrase
        && let Ok(bytes) = std::fs::read(key_path)
    {
        let account = key_account_from_contents(&bytes);
        let _ = store.delete_key_passphrase(&account);
    }
    if let Some((key_path, secret)) = &verified.remember_passphrase
        && let Ok(bytes) = std::fs::read(key_path)
    {
        let account = key_account_from_contents(&bytes);
        let _ = store.set_key_passphrase(&account, secret);
    }
}

/// Pre-populates `SshHost` with any previously remembered password or key passphrase
/// from the OS Keychain before starting an interactive SSH handshake.
pub(crate) fn hydrate_host_credentials_from_keychain(
    host: &mut lyrel_wire::terminal::SshHost,
    store: &dyn CredentialStore,
) {
    if host.password.is_none()
        && let Ok(Some(pw)) = store.password_for(&host.user, &host.host, host.port)
    {
        host.password = Some(pw);
    }
    if host.passphrase.is_none()
        && !host.identity.as_os_str().is_empty()
        && let Ok(bytes) = std::fs::read(&host.identity)
    {
        let account = key_account_from_contents(&bytes);
        if let Ok(Some(pp)) = store.passphrase_for_key(&account) {
            host.passphrase = Some(pp);
        }
    }
}
