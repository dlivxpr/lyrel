//! Attach-only client for the v0.5.x daemons that predate Next.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ControlClient;
use crate::core::config;
use crate::daemon::control::{ControlHello, ControlRequest, ReplyOk, parse_dialect_refusal};
use crate::daemon::protocol::{
    ClientMsg, DaemonMsg, DaemonVersion, FEATURE_MULTI_CLIENT, FEATURE_OBSERVER_REPLAY_END,
    FEATURE_XTGETTCAP_OWNER, WinSize,
};
use crate::daemon::transport::{self, Stream};

const WAIT: Duration = Duration::from_secs(3);
const PANE_DIALECTS: [u32; 2] = [20, 21];
const CONTROL_DIALECTS: [u32; 4] = [24, 25, 29, 32];

#[derive(Clone, Debug)]
pub struct LegacyEndpoint {
    root: PathBuf,
    pane: PathBuf,
    control: PathBuf,
}

impl LegacyEndpoint {
    pub fn discover() -> io::Result<Self> {
        let root = std::env::var_os("LYREL_LEGACY_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                let exe = std::env::current_exe().ok()?;
                config::portable_data_dir(exe.parent()?)
            })
            .or_else(config::legacy_default_config_dir)
            .ok_or_else(|| io::Error::other("could not find the v0.5.x workspace directory"))?;
        Self::at(root)
    }

    pub fn at(root: PathBuf) -> io::Result<Self> {
        #[cfg(unix)]
        let (pane, control) = {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from);
            let temp = std::env::temp_dir();
            let fallbacks = runtime.as_deref().into_iter().chain([temp.as_path()]);
            let control = crate::daemon::control_endpoint::socket_path_in(
                &root,
                &fallbacks.map(Path::to_path_buf).collect::<Vec<_>>(),
            )?;
            (transport::socket_path_for(&root), control)
        };
        #[cfg(windows)]
        let (pane, control) = (root.join("daemon.port"), root.join("control.port"));
        Ok(Self {
            root,
            pane,
            control,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Keep a private copy of workspace layout and per-window view state. The
    /// original remains available to v0.5.x and continues to be written by it.
    pub fn backup_workspace(&self, next_root: &Path) -> io::Result<PathBuf> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        use std::sync::Mutex;

        static BACKUP_WRITER: Mutex<()> = Mutex::new(());
        let _writer = BACKUP_WRITER.lock().unwrap();

        let mut hash = DefaultHasher::new();
        self.root.hash(&mut hash);
        let backup = next_root.join(format!("legacy-v05-workspace-{:016x}", hash.finish()));
        for name in ["machine.json", "views.json"] {
            let destination = backup.join(name);
            if destination.is_file() {
                continue;
            }
            let bytes = match std::fs::read(self.root.join(name)) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            serde_json::from_slice::<serde::de::IgnoredAny>(&bytes)?;
            std::fs::create_dir_all(&backup)?;
            config::write_atomic_private(&destination, &bytes)?;
        }
        Ok(backup)
    }

    /// The two endpoint handshakes are independent. In particular Pane 20
    /// does not tell us whether Control speaks 24 or 25.
    pub fn connect(&self) -> io::Result<LegacyDaemon> {
        let mut pane = connect(&self.pane, "Pane")?;
        ClientMsg::Version.encode(&mut pane)?;
        let version = read_version(&mut pane)?;
        if !PANE_DIALECTS.contains(&version.protocol)
            || !version.has_feature(FEATURE_XTGETTCAP_OWNER)
        {
            return Err(unsupported(format!(
                "legacy Pane {} (build {}) is incompatible",
                version.protocol, version.build
            )));
        }
        let mut hello = ControlHello::host_rpc(uuid::Uuid::new_v4().to_string(), "Lyrel Next");
        hello.control_version = 32;
        let control = match ControlClient::over_stream(connect(&self.control, "Control")?, &hello) {
            Ok(control) => control,
            Err(error) => {
                let Some(refusal) = parse_dialect_refusal(&error.to_string()) else {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("legacy Control: {error}"),
                    ));
                };
                if !CONTROL_DIALECTS.contains(&refusal.peer) {
                    return Err(unsupported(format!(
                        "legacy Control {} is incompatible",
                        refusal.peer
                    )));
                }
                hello.control_version = refusal.peer;
                ControlClient::over_stream(connect(&self.control, "Control")?, &hello)?
            }
        };
        let accepted = control.hello();
        if accepted.build != version.build || accepted.protocol_version != version.protocol {
            return Err(unsupported("legacy Pane and Control endpoints disagree"));
        }
        if !matches!(control.request(ControlRequest::Ping)?, ReplyOk::Pong) {
            return Err(io::Error::other(
                "legacy Control did not accept the negotiated dialect",
            ));
        }
        Ok(LegacyDaemon {
            endpoint: self.clone(),
            version,
            control_version: hello.control_version,
        })
    }
}

#[derive(Clone, Debug)]
pub struct LegacyDaemon {
    endpoint: LegacyEndpoint,
    version: DaemonVersion,
    control_version: u32,
}

impl LegacyDaemon {
    pub fn version(&self) -> &DaemonVersion {
        &self.version
    }

    pub fn control_version(&self) -> u32 {
        self.control_version
    }

    pub fn panes(&self) -> io::Result<Vec<super::PaneInfo>> {
        let mut stream = self.open_pane()?;
        ClientMsg::List.encode(&mut stream)?;
        match DaemonMsg::read(&mut stream)? {
            DaemonMsg::PaneList(panes) => Ok(panes.into_iter().filter(|pane| pane.alive).collect()),
            DaemonMsg::Error(message) => Err(io::Error::other(message)),
            _ => Err(io::Error::other(
                "legacy Pane did not return the terminal list",
            )),
        }
    }

    pub fn has_in_place_takeover(&self) -> bool {
        self.version.has_feature(FEATURE_MULTI_CLIENT)
    }

    pub fn observe(&self, pane_id: u64, size: WinSize) -> io::Result<Stream> {
        let mut stream = self.open_pane()?;
        let request = if self.has_in_place_takeover() {
            ClientMsg::SubscribeViewportAttach.encode(&mut stream)?;
            ClientMsg::SubscribeMultiClient.encode(&mut stream)?;
            ClientMsg::ObserveSince {
                pane_id,
                size,
                since_seq: None,
                ticket: None,
            }
        } else if self.version.has_feature(FEATURE_OBSERVER_REPLAY_END) {
            ClientMsg::ObserveWithReplayEnd { pane_id }
        } else {
            ClientMsg::Observe { pane_id, size }
        };
        request.encode(&mut stream)?;
        stream.flush()?;
        Ok(stream)
    }

    /// Older dialects transfer control by attaching a new controlling stream.
    /// Call this only in response to the explicit user action on an observer.
    pub fn take_control(&self, pane_id: u64, size: WinSize) -> io::Result<Stream> {
        if self.has_in_place_takeover() {
            return Err(io::Error::other(
                "this legacy Pane takes control on its observer stream",
            ));
        }
        let mut stream = self.open_pane()?;
        ClientMsg::Attach {
            pane_id,
            size,
            allow_remote_clipboard_write: false,
        }
        .encode(&mut stream)?;
        stream.flush()?;
        Ok(stream)
    }

    fn open_pane(&self) -> io::Result<Stream> {
        let mut stream = connect(&self.endpoint.pane, "Pane")?;
        ClientMsg::Negotiate {
            protocol: self.version.protocol,
        }
        .encode(&mut stream)?;
        let actual = read_version(&mut stream)?;
        if actual != self.version {
            return Err(unsupported(
                "the legacy Pane daemon changed, reopen the session list",
            ));
        }
        // No GUI graphics, clipboard or out-of-band agent subscriptions.
        ClientMsg::GraphicsCapacity {
            encoded_bytes: 0,
            decoded_bytes: 0,
            offers: false,
        }
        .encode(&mut stream)?;
        Ok(stream)
    }
}

fn read_version(stream: &mut Stream) -> io::Result<DaemonVersion> {
    stream.flush()?;
    match DaemonMsg::read(stream)? {
        DaemonMsg::Version(version) => Ok(version),
        DaemonMsg::Error(message) => Err(unsupported(message)),
        _ => Err(unsupported("legacy Pane did not return its dialect")),
    }
}

fn unsupported(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message.into())
}

fn connect(path: &Path, channel: &str) -> io::Result<Stream> {
    fn open(path: &Path) -> io::Result<Stream> {
        // v0.5.x authenticates via a user-owned private Unix socket, or
        // through the independent per-endpoint loopback token on Windows.
        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
            let metadata = std::fs::symlink_metadata(path)?;
            // SAFETY: geteuid has no preconditions or access to Rust memory.
            if !metadata.file_type().is_socket()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o077 != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "expected a private socket owned by this user",
                ));
            }
        }
        let stream = transport::connect_endpoint_at(path)?;
        stream.set_read_timeout(Some(WAIT))?;
        stream.set_write_timeout(Some(WAIT))?;
        Ok(stream)
    }
    open(path).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("legacy {channel} endpoint at {}: {error}", path.display()),
        )
    })
}
