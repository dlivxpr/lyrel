use std::io::{self, Write};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use lyrel_transport::{ENDPOINT, Endpoint, PUBLIC, PublicEndpoints};
use lyrel_wire::terminal::{
    CLIENT_VERSION, ClientRequest, ClientResponse, Launch, ManagedSsh, SshHost,
};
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
        let key = keys::load_secret_key(&host.identity, None).context("reading SSH identity")?;
        let config = client::Config {
            keepalive_interval: Some(Duration::from_secs(10)),
            keepalive_max: 3,
            ..Default::default()
        };
        let mut session = client::connect(Arc::new(config), address, Verify(host))
            .await
            .context("SSH connection or pinned host verification failed")?;
        let hash = session.best_supported_rsa_hash().await?.flatten();
        let key = keys::PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        if !session.authenticate_publickey(user, key).await?.success() {
            bail!("SSH public-key authentication refused");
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
        std::fs::read(state.join(ENDPOINT)).context("managed Runtime unavailable")?;
    io::stdout().lock().write_all(&advertisement)?;
    println!();
    Ok(())
}

pub(crate) fn probe(state: &Path) -> Result<()> {
    let wire =
        Endpoint::runtime(state).and_then(|endpoint| endpoint.connect(CLIENT_VERSION, PUBLIC));
    let mut wire = match wire {
        Ok(wire) => wire,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            println!("lyrel-next: offline");
            return Ok(());
        }
        Err(error) => {
            return Err(error)
                .context("managed Runtime endpoint is incompatible or could not be authenticated");
        }
    };
    wire.send(&ClientRequest::List)?;
    match wire.recv::<ClientResponse>()? {
        ClientResponse::Listed(_) => println!("lyrel-next: ready"),
        ClientResponse::Error { .. } => println!("lyrel-next: transferring"),
        _ => bail!("incompatible managed Runtime response"),
    }
    Ok(())
}

fn endpoint_command(runtime: &str, state: &str) -> String {
    if runtime.as_bytes().get(1) == Some(&b':') || runtime.starts_with("\\\\") {
        use base64::Engine as _;
        let literal = |value: &str| value.replace(['\'', '‘', '’', '‚', '‛'], "''");
        let script = format!(
            "[Console]::OutputEncoding = [Text.Encoding]::UTF8; & '{}' '{}' --endpoint; exit $LASTEXITCODE",
            literal(runtime),
            literal(state)
        );
        let utf16: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16);
        format!("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand {encoded}")
    } else {
        format!("{} {} --endpoint", quote(runtime), quote(state))
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct ManagedRoute {
    #[serde(flatten)]
    spec: ManagedSsh,
    #[serde(default)]
    prefer_push: bool,
}

pub(crate) fn managed(ManagedRoute { spec, prefer_push }: ManagedRoute) -> Result<()> {
    reactor()?.block_on(async {
        let session = connect(spec.host).await?;
        let mut lookup = session.channel_open_session().await?;
        lookup
            .exec(true, endpoint_command(&spec.runtime, &spec.state))
            .await?;
        accepted(&mut lookup, "managed endpoint discovery").await?;
        let mut output = Vec::new();
        let mut code = None;
        tokio::time::timeout(Duration::from_secs(8), async {
            while let Some(event) = lookup.wait().await {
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
        .context("managed Runtime endpoint discovery timed out")??;
        if code != Some(0) {
            bail!("managed Runtime endpoint is unavailable or incompatible");
        }
        let mut endpoints: PublicEndpoints = serde_json::from_slice(&output)
            .context("incompatible managed Runtime endpoint record")?;
        let endpoint = if prefer_push {
            endpoints.push.as_mut().unwrap_or(&mut endpoints.legacy)
        } else {
            &mut endpoints.legacy
        };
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
            if prefer_push {
                serde_json::to_writer(&mut out, &endpoints)?;
            } else {
                serde_json::to_writer(&mut out, &endpoints.legacy)?;
            }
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
    use lyrel_protocol::host::{DocumentVersion, DocumentWrite, WriteBaseline};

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
