//! Interactive SSH host-key verification and credential authentication probe.
//!
//! Runs a real `russh` handshake on a background Tokio runtime paired with a
//! synchronous channel broker (`SshAuthPrompt` / `SshAuthAnswer`) so the GUI
//! can interactively:
//! - Verify and trust unknown host keys into `known_hosts`
//! - Confirm and override changed host keys (`known_hosts` supersede + append)
//! - Unlock encrypted private keys via Passphrase prompt
//! - Respond to Password and `keyboard-interactive` (2FA / OTP) challenges

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lyrel_foundation::known_hosts::{self, HostKeyStatus};
use lyrel_wire::terminal::SshHost;
use russh::client::{self, KeyboardInteractiveAuthResponse};
use russh::keys;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KiPromptRow {
    pub prompt: String,
    pub echo: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshAuthPrompt {
    HostKeyUnknown {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        previously_known_as: Option<String>,
    },
    HostKeyChanged {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
        old_fingerprint: String,
    },
    KeyPassphrase {
        key_path: PathBuf,
        rejected: bool,
    },
    Password {
        user: String,
        host: String,
        port: u16,
        rejected: bool,
    },
    KeyboardInteractive {
        name: String,
        instructions: String,
        prompts: Vec<KiPromptRow>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshAuthAnswer {
    AcceptHostKey { remember: bool },
    Secret { value: String, remember: bool },
    KeyboardInteractive { answers: Vec<String> },
    Cancel,
}

#[derive(Clone, Debug)]
pub struct VerifiedSshResult {
    pub host: SshHost,
    pub remember_password: Option<(String, String, u16, String)>,
    pub delete_password: Option<(String, String, u16)>,
    pub remember_passphrase: Option<(PathBuf, String)>,
    pub delete_passphrase: Option<PathBuf>,
}

/// Interactive channel pair bridging `verify_and_authenticate_ssh` to the GUI modal.
pub struct SshPromptBridge {
    pub prompt_rx: smol::channel::Receiver<(SshAuthPrompt, smol::channel::Sender<SshAuthAnswer>)>,
}

struct InteractiveHandler {
    host: SshHost,
    prompt_tx: smol::channel::Sender<(SshAuthPrompt, smol::channel::Sender<SshAuthAnswer>)>,
    banners: Arc<Mutex<Vec<String>>>,
}

impl InteractiveHandler {
    fn ask(&self, prompt: SshAuthPrompt) -> SshAuthAnswer {
        let (reply_tx, reply_rx) = smol::channel::bounded(1);
        if self.prompt_tx.send_blocking((prompt, reply_tx)).is_err() {
            return SshAuthAnswer::Cancel;
        }
        reply_rx.recv_blocking().unwrap_or(SshAuthAnswer::Cancel)
    }
}

impl client::Handler for InteractiveHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        presented: &keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let keys::PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        let status = known_hosts::check_in_file(
            &self.host.known_hosts,
            &self.host.host,
            self.host.port,
            key,
        );
        match status {
            HostKeyStatus::Known => Ok(true),
            HostKeyStatus::Revoked => {
                anyhow::bail!("SSH server host key is explicitly @revoked in known_hosts")
            }
            HostKeyStatus::Unknown => {
                let fp = known_hosts::fingerprint_sha256(key);
                let alg = key.algorithm().as_str().to_string();
                let answer = self.ask(SshAuthPrompt::HostKeyUnknown {
                    host: self.host.host.clone(),
                    port: self.host.port,
                    algorithm: alg,
                    fingerprint: fp,
                    previously_known_as: None,
                });
                match answer {
                    SshAuthAnswer::AcceptHostKey { remember } => {
                        if remember && !self.host.known_hosts.as_os_str().is_empty() {
                            known_hosts::append_trusted_to(
                                &self.host.known_hosts,
                                &self.host.host,
                                self.host.port,
                                key,
                            )?;
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            HostKeyStatus::ChangedAlgorithm {
                known_algorithm, ..
            } => {
                let fp = known_hosts::fingerprint_sha256(key);
                let alg = key.algorithm().as_str().to_string();
                let answer = self.ask(SshAuthPrompt::HostKeyUnknown {
                    host: self.host.host.clone(),
                    port: self.host.port,
                    algorithm: alg,
                    fingerprint: fp,
                    previously_known_as: Some(known_algorithm),
                });
                match answer {
                    SshAuthAnswer::AcceptHostKey { remember } => {
                        if remember && !self.host.known_hosts.as_os_str().is_empty() {
                            known_hosts::append_trusted_to(
                                &self.host.known_hosts,
                                &self.host.host,
                                self.host.port,
                                key,
                            )?;
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
            HostKeyStatus::Changed {
                old_fingerprint_sha256,
            } => {
                let fp = known_hosts::fingerprint_sha256(key);
                let alg = key.algorithm().as_str().to_string();
                let answer = self.ask(SshAuthPrompt::HostKeyChanged {
                    host: self.host.host.clone(),
                    port: self.host.port,
                    algorithm: alg,
                    fingerprint: fp,
                    old_fingerprint: old_fingerprint_sha256,
                });
                match answer {
                    SshAuthAnswer::AcceptHostKey { remember } => {
                        if remember && !self.host.known_hosts.as_os_str().is_empty() {
                            let _ = known_hosts::forget_superseded_in_file(
                                &self.host.known_hosts,
                                &self.host.host,
                                self.host.port,
                                key,
                            );
                            known_hosts::append_trusted_to(
                                &self.host.known_hosts,
                                &self.host.host,
                                self.host.port,
                                key,
                            )?;
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                }
            }
        }
    }

    async fn auth_banner(
        &mut self,
        banner: &str,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let trimmed = banner.trim();
        if !trimmed.is_empty()
            && let Ok(mut guard) = self.banners.lock()
        {
            guard.push(trimmed.to_string());
        }
        Ok(())
    }
}

/// Starts a background interactive SSH host-key + authentication handshake.
///
/// Returns `(prompt_bridge, result_receiver)` so the GUI can display modal prompts
/// on demand and receive the verified `VerifiedSshResult` once trust & auth succeed.
pub fn start_interactive_ssh_verify(
    host: SshHost,
) -> (
    SshPromptBridge,
    smol::channel::Receiver<Result<VerifiedSshResult, String>>,
) {
    let (prompt_tx, prompt_rx) = smol::channel::bounded(4);
    let (done_tx, done_rx) = smol::channel::bounded(1);
    std::thread::Builder::new()
        .name("lyrel-ssh-verify".into())
        .spawn(move || {
            let outcome = run_verify(host, prompt_tx).map_err(|e| format!("{e:#}"));
            let _ = done_tx.send_blocking(outcome);
        })
        .ok();
    (SshPromptBridge { prompt_rx }, done_rx)
}

fn ask_sync(
    prompt_tx: &smol::channel::Sender<(SshAuthPrompt, smol::channel::Sender<SshAuthAnswer>)>,
    prompt: SshAuthPrompt,
) -> SshAuthAnswer {
    let (reply_tx, reply_rx) = smol::channel::bounded(1);
    if prompt_tx.send_blocking((prompt, reply_tx)).is_err() {
        return SshAuthAnswer::Cancel;
    }
    reply_rx.recv_blocking().unwrap_or(SshAuthAnswer::Cancel)
}

fn run_verify(
    mut host: SshHost,
    prompt_tx: smol::channel::Sender<(SshAuthPrompt, smol::channel::Sender<SshAuthAnswer>)>,
) -> anyhow::Result<VerifiedSshResult> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let config = client::Config {
            keepalive_interval: Some(Duration::from_secs(10)),
            keepalive_max: 2,
            ..Default::default()
        };
        let banners = Arc::new(Mutex::new(Vec::new()));
        let handler = InteractiveHandler {
            host: host.clone(),
            prompt_tx: prompt_tx.clone(),
            banners,
        };
        let mut session = tokio::time::timeout(
            Duration::from_secs(60),
            client::connect(
                Arc::new(config),
                (host.host.clone(), host.port),
                handler,
            ),
        )
        .await
        .map_err(|_| anyhow::anyhow!("SSH connection timed out"))??;

        let mut remember_password = None;
        let mut delete_password = None;
        let mut remember_passphrase = None;
        let mut delete_passphrase = None;

        // 1. Try public-key authentication (with interactive passphrase prompt if encrypted).
        let mut authed = false;
        if !host.identity.as_os_str().is_empty() && host.identity.exists() {
            let mut rejected = false;
            let mut attempt_pass = host.passphrase.clone();
            for attempt in 0..3 {
                match keys::load_secret_key(&host.identity, attempt_pass.as_deref()) {
                    Ok(secret) => {
                        let hash = session.best_supported_rsa_hash().await?.flatten();
                        let with_alg = keys::PrivateKeyWithHashAlg::new(Arc::new(secret), hash);
                        if session
                            .authenticate_publickey(&host.user, with_alg)
                            .await?
                            .success()
                        {
                            host.passphrase = attempt_pass;
                            authed = true;
                        }
                        break;
                    }
                    Err(_) if attempt < 2 => {
                        let was_stored = attempt == 0 && attempt_pass.is_some();
                        let ans = ask_sync(
                            &prompt_tx,
                            SshAuthPrompt::KeyPassphrase {
                                key_path: host.identity.clone(),
                                rejected: rejected || was_stored,
                            },
                        );
                        match ans {
                            SshAuthAnswer::Secret { value, remember } => {
                                if remember {
                                    remember_passphrase =
                                        Some((host.identity.clone(), value.clone()));
                                    delete_passphrase = None;
                                } else if rejected || was_stored {
                                    delete_passphrase = Some(host.identity.clone());
                                }
                                attempt_pass = Some(value);
                                rejected = true;
                            }
                            _ => anyhow::bail!("SSH authentication cancelled"),
                        }
                    }
                    Err(_) => break,
                }
            }
        }

        // 2. Try saved password first if present.
        let mut stored_pw_rejected = false;
        if !authed && let Some(saved_pw) = host.password.clone() {
            if session
                .authenticate_password(&host.user, &saved_pw)
                .await?
                .success()
            {
                authed = true;
            } else {
                stored_pw_rejected = true;
            }
        }

        // 3. Try keyboard-interactive (supports 2FA / TOTP / Duo / PAM challenges).
        if !authed
            && let Ok(mut ki_resp) = session
                .authenticate_keyboard_interactive_start(&host.user, None)
                .await
        {
            loop {
                match ki_resp {
                    KeyboardInteractiveAuthResponse::Success => {
                        authed = true;
                        break;
                    }
                    KeyboardInteractiveAuthResponse::Failure { .. } => break,
                    KeyboardInteractiveAuthResponse::InfoRequest {
                        name,
                        instructions,
                        prompts,
                    } => {
                        if prompts.is_empty() {
                            ki_resp = session
                                .authenticate_keyboard_interactive_respond(Vec::new())
                                .await?;
                            continue;
                        }
                        let rows = prompts
                            .into_iter()
                            .map(|p| KiPromptRow {
                                prompt: p.prompt,
                                echo: p.echo,
                            })
                            .collect();
                        let ans = ask_sync(
                            &prompt_tx,
                            SshAuthPrompt::KeyboardInteractive {
                                name,
                                instructions,
                                prompts: rows,
                            },
                        );
                        match ans {
                            SshAuthAnswer::KeyboardInteractive { answers } => {
                                ki_resp = session
                                    .authenticate_keyboard_interactive_respond(answers)
                                    .await?;
                            }
                            _ => anyhow::bail!("SSH keyboard-interactive authentication cancelled"),
                        }
                    }
                }
            }
        }

        // 4. Interactive password prompt loop.
        if !authed {
            let mut rejected = stored_pw_rejected;
            for _ in 0..3 {
                let ans = ask_sync(
                    &prompt_tx,
                    SshAuthPrompt::Password {
                        user: host.user.clone(),
                        host: host.host.clone(),
                        port: host.port,
                        rejected,
                    },
                );
                match ans {
                    SshAuthAnswer::Secret { value, remember } => {
                        if session
                            .authenticate_password(&host.user, &value)
                            .await?
                            .success()
                        {
                            host.password = Some(value.clone());
                            if remember {
                                remember_password = Some((
                                    host.user.clone(),
                                    host.host.clone(),
                                    host.port,
                                    value,
                                ));
                                delete_password = None;
                            } else if rejected {
                                delete_password =
                                    Some((host.user.clone(), host.host.clone(), host.port));
                            }
                            authed = true;
                            break;
                        }
                        rejected = true;
                    }
                    _ => anyhow::bail!("SSH authentication cancelled"),
                }
            }
        }

        let _ = session
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;

        if !authed {
            anyhow::bail!("SSH authentication failed for {}@{}", host.user, host.host);
        }

        Ok(VerifiedSshResult {
            host,
            remember_password,
            delete_password,
            remember_passphrase,
            delete_passphrase,
        })
    })
}
