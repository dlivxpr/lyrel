use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_transport::{Endpoint, PUSH_ENDPOINT};
use lyrel_wire::push::{CONTROL, Command, Control};
use lyrel_wire::terminal::{ClientRequest, ClientResponse, Launch, ManagedSsh, SshHost};
use russh::{Channel, ChannelMsg, client, keys};
use tokio::net::TcpListener;

pub(crate) struct Verify(SshHost);

impl client::Handler for Verify {
    type Error = anyhow::Error;

    async fn check_server_key(&mut self, presented: &keys::PublicKeyOrCertificate) -> Result<bool> {
        let keys::PublicKeyOrCertificate::PublicKey { key, .. } = presented else {
            return Ok(false);
        };
        let host = &self.0;
        keys::known_hosts::check_known_hosts_path(&host.host, host.port, key, &host.known_hosts)
            .context("SSH host key did not match the pinned known_hosts entry")
    }
}

pub(crate) fn reactor() -> Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

pub(crate) async fn connect(host: SshHost) -> Result<client::Handle<Verify>> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let address = (host.host.clone(), host.port);
        let user = host.user.clone();
        let passphrase = host.passphrase.clone();
        let password = host.password.clone();
        let identity = host.identity.clone();
        let config = client::Config {
            keepalive_interval: Some(Duration::from_secs(10)),
            keepalive_max: 3,
            ..Default::default()
        };
        let mut session = client::connect(Arc::new(config), address, Verify(host))
            .await
            .context("SSH connection or pinned host verification failed")?;

        let mut authenticated = false;
        let mut key_error: Option<anyhow::Error> = None;
        if !identity.as_os_str().is_empty() {
            match keys::load_secret_key(&identity, passphrase.as_deref()) {
                Ok(key) => {
                    let hash = session.best_supported_rsa_hash().await?.flatten();
                    let key = keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash);
                    if session.authenticate_publickey(&user, key).await?.success() {
                        authenticated = true;
                    } else {
                        key_error = Some(anyhow::anyhow!("SSH public-key authentication refused"));
                    }
                }
                Err(err) => {
                    key_error = Some(anyhow::Error::new(err).context("reading SSH identity"));
                }
            }
        }
        if !authenticated && let Some(pw) = password {
            if session.authenticate_password(&user, pw).await?.success() {
                authenticated = true;
            } else {
                bail!("SSH password authentication refused");
            }
        }
        if !authenticated {
            if let Some(err) = key_error {
                return Err(err);
            }
            bail!("SSH authentication refused (no valid identity key or password)");
        }
        Ok(session)
    })
    .await
    .context("SSH connection timed out")?
}

pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub(crate) async fn accepted(channel: &mut Channel<client::Msg>, operation: &str) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => return Ok(()),
                Some(ChannelMsg::WindowAdjusted { .. }) => continue,
                Some(message) => bail!(
                    "SSH server did not accept {operation}: {}",
                    match message {
                        ChannelMsg::Failure => "refused",
                        ChannelMsg::Eof | ChannelMsg::Close => "channel closed",
                        _ => "unexpected channel message",
                    }
                ),
                None => bail!("SSH channel closed before confirming {operation}"),
            }
        }
    })
    .await
    .with_context(|| format!("SSH server did not confirm {operation}"))?
}

pub(crate) async fn open_terminal(
    session: &client::Handle<Verify>,
    launch: Launch,
) -> Result<Channel<client::Msg>> {
    let mut channel = session.channel_open_session().await?;
    channel
        .request_pty(
            true,
            "xterm-256color",
            u32::from(launch.size.cols),
            u32::from(launch.size.rows),
            0,
            0,
            &[],
        )
        .await?;
    accepted(&mut channel, "terminal allocation").await?;
    if launch.argv.is_empty() && launch.cwd.is_none() {
        channel.request_shell(true).await?;
    } else {
        let mut command = String::new();
        if let Some(dir) = launch.cwd {
            command.push_str(&format!("cd {} && ", quote(&dir)));
        }
        if launch.argv.is_empty() {
            command.push_str("exec \"${SHELL:-/bin/sh}\" -l");
        } else {
            command.push_str("exec ");
            command.push_str(
                &launch
                    .argv
                    .iter()
                    .map(|arg| quote(arg))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        channel.exec(true, command).await?;
    }
    accepted(&mut channel, "terminal startup").await?;
    Ok(channel)
}

pub(crate) fn endpoint(state: &Path) -> Result<()> {
    let advertisement =
        std::fs::read(state.join(PUSH_ENDPOINT)).context("managed Runtime unavailable")?;
    io::stdout().lock().write_all(&advertisement)?;
    println!();
    Ok(())
}

pub(crate) fn probe(state: &Path) -> Result<()> {
    let wire = Endpoint::push_runtime(state).and_then(|endpoint| endpoint.connect_push());
    let mut wire = match wire {
        Ok(wire) => wire,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            println!("{}", lyrel_foundation::runtime_helpers::PROBE_OFFLINE);
            return Ok(());
        }
        Err(error) => {
            return Err(error)
                .context("managed Runtime endpoint is incompatible or could not be authenticated");
        }
    };
    wire.send(CONTROL, &Command::Request(ClientRequest::List))?;
    loop {
        let Some((channel, payload)) = wire.receive()? else {
            continue;
        };
        if channel != CONTROL {
            continue;
        }
        if let Control::Reply(response) = serde_json::from_slice::<Control>(payload)? {
            match response {
                ClientResponse::Listed(_) => {
                    println!("{}", lyrel_foundation::runtime_helpers::PROBE_READY)
                }
                ClientResponse::Error { .. } => {
                    println!("{}", lyrel_foundation::runtime_helpers::PROBE_TRANSFERRING)
                }
                _ => bail!("incompatible managed Runtime response"),
            }
            break;
        }
    }
    Ok(())
}

fn is_windows_remote(runtime: &str) -> bool {
    runtime.as_bytes().get(1) == Some(&b':') || runtime.starts_with("\\\\")
}

fn encode_powershell_command(script: &str) -> String {
    use base64::Engine as _;
    let utf16: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
    format!("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}")
}

fn ps_literal(value: &str) -> String {
    value.replace(['\'', '‘', '’', '‚', '‛'], "''")
}

fn posix_runtime_preamble(runtime: &str, state: &str) -> String {
    let rt_expr = if runtime.is_empty() {
        "RT=\"$(command -v lyrel-runtime || printf '%s' \"$HOME/.local/bin/lyrel-runtime\")\""
            .to_owned()
    } else {
        format!("RT={}", quote(runtime))
    };
    let st_expr = if state.is_empty() {
        format!(
            "ST=\"$HOME/.config/lyrel/{}\"",
            lyrel_foundation::runtime_helpers::RUNTIME_STATE_SUBDIR
        )
    } else {
        format!("ST={}", quote(state))
    };
    format!("{rt_expr}; {st_expr}")
}

fn endpoint_command(runtime: &str, state: &str) -> String {
    if is_windows_remote(runtime) {
        let script = format!(
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; & '{}' '{}' --endpoint; exit $LASTEXITCODE",
            ps_literal(runtime),
            ps_literal(state)
        );
        encode_powershell_command(&script)
    } else if runtime.is_empty() || state.is_empty() {
        let preamble = posix_runtime_preamble(runtime, state);
        format!("{preamble}; \"$RT\" \"$ST\" --endpoint")
    } else {
        format!("{} {} --endpoint", quote(runtime), quote(state))
    }
}

pub(crate) fn bootstrap_command(runtime: &str, state: &str, holder: Option<&str>) -> String {
    if is_windows_remote(runtime) {
        let args = match holder {
            Some(holder) => format!("@('{}', '{}')", ps_literal(state), ps_literal(holder)),
            None => format!("@('{}')", ps_literal(state)),
        };
        let script = format!(
            "$ErrorActionPreference = 'Stop'; Start-Process -FilePath '{}' -ArgumentList {} -WindowStyle Hidden",
            ps_literal(runtime),
            args
        );
        encode_powershell_command(&script)
    } else if runtime.is_empty() || state.is_empty() {
        let preamble = posix_runtime_preamble(runtime, state);
        let holder_arg = holder.map(|h| format!(" {}", quote(h))).unwrap_or_default();
        format!(
            "{preamble}; if test -x \"$RT\"; then nohup \"$RT\" \"$ST\"{holder_arg} </dev/null >/dev/null 2>&1 & else exit 1; fi"
        )
    } else {
        let holder_arg = holder.map(|h| format!(" {}", quote(h))).unwrap_or_default();
        format!(
            "if test -x {}; then nohup {} {}{} </dev/null >/dev/null 2>&1 & else exit 1; fi",
            quote(runtime),
            quote(runtime),
            quote(state),
            holder_arg
        )
    }
}

async fn run_exec(
    session: &client::Handle<Verify>,
    command: &str,
    operation: &str,
) -> Result<(Option<u32>, Vec<u8>)> {
    let mut channel = session.channel_open_session().await?;
    channel.exec(true, command).await?;
    accepted(&mut channel, operation).await?;
    let mut output = Vec::new();
    let mut code = None;
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(event) = channel.wait().await {
            match event {
                ChannelMsg::Data { data } if output.len() + data.len() <= 4096 => {
                    output.extend_from_slice(&data)
                }
                ChannelMsg::Data { .. } => bail!("invalid managed Runtime endpoint record"),
                ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok(())
    })
    .await
    .with_context(|| format!("{operation} timed out"))??;
    Ok((code, output))
}

#[derive(serde::Deserialize)]
struct DiscoveredEndpoint {
    #[serde(flatten)]
    endpoint: Endpoint,
    #[serde(default)]
    push: Option<Endpoint>,
}

async fn discover_endpoints(
    session: &client::Handle<Verify>,
    runtime: &str,
    state: &str,
) -> Result<Endpoint> {
    let cmd = endpoint_command(runtime, state);
    let (code, output) = run_exec(session, &cmd, "managed endpoint discovery").await?;
    if code != Some(0) {
        bail!("managed Runtime endpoint is unavailable or incompatible");
    }
    let discovered: DiscoveredEndpoint =
        serde_json::from_slice(&output).context("incompatible managed Runtime endpoint record")?;
    Ok(discovered.push.unwrap_or(discovered.endpoint))
}

#[derive(serde::Deserialize)]
pub(crate) struct ManagedRoute {
    #[serde(flatten)]
    spec: ManagedSsh,
    #[serde(default)]
    prefer_push: bool,
    #[serde(default)]
    bootstrap: bool,
    #[serde(default)]
    holder: Option<String>,
}

pub(crate) fn managed(
    ManagedRoute {
        spec,
        prefer_push,
        bootstrap,
        holder,
    }: ManagedRoute,
) -> Result<()> {
    reactor()?.block_on(async {
        let session = connect(spec.host).await?;
        let mut endpoint = match discover_endpoints(&session, &spec.runtime, &spec.state).await {
            Ok(endpoint) => endpoint,
            Err(_) if bootstrap => {
                let start_cmd = bootstrap_command(&spec.runtime, &spec.state, holder.as_deref());
                let (code, _) =
                    run_exec(&session, &start_cmd, "managed Runtime SSH bootstrap").await?;
                if code != Some(0) {
                    bail!("independent managed Runtime SSH bootstrap failed");
                }
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                loop {
                    match discover_endpoints(&session, &spec.runtime, &spec.state).await {
                        Ok(endpoint) => break endpoint,
                        Err(err) if tokio::time::Instant::now() >= deadline => {
                            return Err(err).context(
                                "managed Runtime did not publish endpoint after SSH bootstrap",
                            );
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
            Err(err) => return Err(err),
        };
        let _ = prefer_push;
        if endpoint.address.ip() != std::net::IpAddr::V4(Ipv4Addr::LOCALHOST) {
            bail!("managed Runtime did not advertise a loopback endpoint");
        }
        let remote_port = endpoint.address.port();
        let forwarded = session
            .channel_open_direct_tcpip("127.0.0.1", u32::from(remote_port), "127.0.0.1", 0)
            .await
            .context("managed Runtime endpoint is unreachable")?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        endpoint.address = listener.local_addr()?;
        {
            let mut out = io::stdout().lock();
            serde_json::to_writer(&mut out, &endpoint)?;
            writeln!(out)?;
            out.flush()?;
        }
        let (mut client, _) =
            tokio::time::timeout(Duration::from_secs(5), listener.accept()).await??;
        client.set_nodelay(true)?;
        let mut stream = forwarded.into_stream();
        tokio::io::copy_bidirectional(&mut client, &mut stream).await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lyrel_foundation::host::{DocumentVersion, DocumentWrite, WriteBaseline};

    #[test]
    #[ignore = "requires the isolated OpenSSH fixture"]
    fn bare_sftp_without_posix_rename_offers_safe_alternatives() {
        let fixture = |key| std::env::var(format!("LYREL_TEST_SSH_{key}")).unwrap();
        assert_eq!(fixture("REMOTE_HOME"), "/home/fixture");
        let host = SshHost {
            host: fixture("HOST"),
            port: fixture("PORT").parse().unwrap(),
            user: fixture("USER"),
            identity: fixture("IDENTITY").into(),
            known_hosts: fixture("KNOWN_HOSTS").into(),
            passphrase: None,
            password: None,
        };
        reactor().unwrap().block_on(async {
            let connection = connect(host).await.unwrap();
            let mut channel = connection.channel_open_session().await.unwrap();
            channel
                .exec(true, "exec /usr/lib/openssh/sftp-server -P posix-rename")
                .await
                .unwrap();
            accepted(&mut channel, "restricted SFTP").await.unwrap();
            let sftp = lyrel_sftp::Session::open(channel.into_stream())
                .await
                .unwrap();
            let path = format!("/home/fixture/missing-replace-{}", uuid::Uuid::new_v4());
            let draft_path = format!("{path}.draft");
            let original = b"original bytes";
            let draft = b"full draft without replacement";
            sftp.write(&path, original, WriteBaseline::Missing)
                .await
                .unwrap();
            let refused = sftp
                .write(
                    &path,
                    draft,
                    WriteBaseline::Version(DocumentVersion::of_bytes(original)),
                )
                .await
                .unwrap_err();
            assert!(
                refused
                    .to_string()
                    .contains("use Save As or explicit overwrite")
            );
            assert_eq!(sftp.read(&path, 64).await.unwrap().unwrap(), original);
            assert!(matches!(
                sftp.write(&draft_path, draft, WriteBaseline::Missing)
                    .await
                    .unwrap(),
                DocumentWrite::Saved { .. }
            ));
            assert_eq!(sftp.read(&draft_path, 64).await.unwrap().unwrap(), draft);
            assert!(matches!(
                sftp.write(&path, draft, WriteBaseline::Overwrite)
                    .await
                    .unwrap(),
                DocumentWrite::Saved { .. }
            ));
            assert_eq!(sftp.read(&path, 64).await.unwrap().unwrap(), draft);
        });
    }
}
