//! Real native-SSH fixture driving `lyrel-runtime + lyrel-holder` over SSH
//! with zero legacy daemon dependencies.
//!
//! Configured via environment variables (`LYREL_TEST_SSH_HOST`,
//! `LYREL_TEST_SSH_PORT`, `LYREL_TEST_SSH_USER`, `LYREL_TEST_SSH_KEY`,
//! `LYREL_TEST_SSH_KNOWN_HOSTS`, `LYREL_TEST_SSH_REMOTE_RUNTIME`,
//! `LYREL_TEST_SSH_REMOTE_STATE`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Result;
use lyrel_client::PushClient;
use lyrel_wire::terminal::{ManagedSsh, Size, SshHost};

pub const STREAM_WITHIN: Duration = Duration::from_secs(90);

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(result, "{byte:02x}").unwrap();
    }
    result
}

pub fn default_size() -> Size {
    Size { cols: 80, rows: 24 }
}

fn required(name: &str) -> String {
    std::env::var(name)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| panic!("real native SSH prerequisite missing: {name}"))
}

/// Real native-SSH Next fixture targeting a remote `lyrel-runtime + lyrel-holder`.
pub struct NativeSshFixture {
    local_runtime: PathBuf,
    spec: ManagedSsh,
}

impl NativeSshFixture {
    pub fn from_env(local_runtime: PathBuf) -> Self {
        let host = required("LYREL_TEST_SSH_HOST");
        let port: u16 = std::env::var("LYREL_TEST_SSH_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(22);
        let user = required("LYREL_TEST_SSH_USER");
        let identity = PathBuf::from(required("LYREL_TEST_SSH_KEY"));
        let known_hosts = PathBuf::from(required("LYREL_TEST_SSH_KNOWN_HOSTS"));
        let runtime = required("LYREL_TEST_SSH_REMOTE_RUNTIME");
        let state = required("LYREL_TEST_SSH_REMOTE_STATE");
        Self {
            local_runtime,
            spec: ManagedSsh {
                host: SshHost {
                    host,
                    port,
                    user,
                    identity,
                    known_hosts,
                    passphrase: None,
                    password: None,
                },
                runtime,
                state,
            },
        }
    }

    pub fn spec(&self) -> &ManagedSsh {
        &self.spec
    }

    pub fn local_runtime(&self) -> &Path {
        &self.local_runtime
    }

    pub fn connect(&self) -> Result<PushClient> {
        PushClient::prefer_managed_bootstrap(&self.local_runtime, &self.spec, None)?
            .ok_or_else(|| anyhow::anyhow!("remote managed Lyrel runtime unavailable"))
    }
}
