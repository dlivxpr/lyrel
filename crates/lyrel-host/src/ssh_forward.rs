//! Real SSH port-forwarding tunnel lifecycle manager for desktop & headless hosts.
//!
//! Launches and supervises controlled `ssh -N -o ExitOnForwardFailure=yes` tunnels
//! for Local (`-L`), Remote (`-R`), and Dynamic SOCKS5 (`-D`) forwards, probes
//! listening sockets for readiness, tracks live child health & stderr diagnostics,
//! and guarantees clean process termination on toggle-off, delete, disconnect, or drop.

use std::io::Read as _;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lyrel_wire::terminal::SshHost;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TunnelKind {
    Local,
    Remote,
    Dynamic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TunnelSpec {
    pub kind: TunnelKind,
    pub bind_host: String,
    pub bind_port: u16,
    pub target_host: String,
    pub target_port: u16,
}

/// Live handle to a running SSH port-forwarding tunnel process.
///
/// Dropping this handle kills and reaps the child `ssh` process immediately so
/// closed tabs, disconnected sessions, or toggled-off rules never leak tunnels.
pub struct ActiveTunnel {
    pub spec: TunnelSpec,
    pub pid: u32,
    child: Arc<Mutex<Option<Child>>>,
}

impl ActiveTunnel {
    /// Starts a real SSH tunnel against `ssh_host` and verifies readiness before returning.
    pub fn start(ssh_host: &SshHost, mut spec: TunnelSpec) -> Result<Self, String> {
        if spec.bind_host.trim().is_empty() {
            spec.bind_host = "127.0.0.1".to_string();
        }
        // For local & dynamic binds, verify port availability (or allocate an ephemeral port
        // when `bind_port == 0`) BEFORE spawning `ssh` so port conflicts report deterministically.
        if matches!(spec.kind, TunnelKind::Local | TunnelKind::Dynamic) {
            let bind_addr = format!("{}:{}", spec.bind_host, spec.bind_port);
            match TcpListener::bind(&bind_addr) {
                Ok(listener) => {
                    if spec.bind_port == 0
                        && let Ok(local) = listener.local_addr()
                    {
                        spec.bind_port = local.port();
                    }
                    drop(listener);
                }
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                    return Err(format!("Port {} is already in use", spec.bind_port));
                }
                Err(err) => {
                    return Err(format!("Cannot bind {bind_addr}: {err}"));
                }
            }
        }
        if spec.bind_port == 0 {
            return Err("Bind port must be non-zero".to_string());
        }

        let mut cmd = Command::new("ssh");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            cmd.creation_flags(0x0800_0000);
        }
        cmd.arg("-N")
            .arg("-o")
            .arg("ExitOnForwardFailure=yes")
            .arg("-o")
            .arg("BatchMode=yes")
            .arg("-o")
            .arg("ServerAliveInterval=15")
            .arg("-o")
            .arg("ServerAliveCountMax=3")
            .arg("-p")
            .arg(ssh_host.port.to_string());

        if !ssh_host.identity.as_os_str().is_empty() {
            cmd.arg("-i").arg(&ssh_host.identity);
        }
        if !ssh_host.known_hosts.as_os_str().is_empty() {
            cmd.arg("-o")
                .arg(format!(
                    "UserKnownHostsFile={}",
                    ssh_host.known_hosts.display()
                ))
                .arg("-o")
                .arg("StrictHostKeyChecking=yes");
        }

        match spec.kind {
            TunnelKind::Local => {
                cmd.arg("-L").arg(format!(
                    "{}:{}:{}:{}",
                    spec.bind_host, spec.bind_port, spec.target_host, spec.target_port
                ));
            }
            TunnelKind::Remote => {
                cmd.arg("-R").arg(format!(
                    "{}:{}:{}:{}",
                    spec.bind_host, spec.bind_port, spec.target_host, spec.target_port
                ));
            }
            TunnelKind::Dynamic => {
                cmd.arg("-D")
                    .arg(format!("{}:{}", spec.bind_host, spec.bind_port));
            }
        }

        let destination = if ssh_host.user.trim().is_empty() {
            ssh_host.host.clone()
        } else {
            format!("{}@{}", ssh_host.user, ssh_host.host)
        };
        cmd.arg(&destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        let mut child = cmd
            .spawn()
            .map_err(|err| format!("Failed to spawn ssh tunnel: {err}"))?;
        let pid = child.id();

        match spec.kind {
            TunnelKind::Local | TunnelKind::Dynamic => {
                let probe_ip: std::net::IpAddr = spec
                    .bind_host
                    .parse()
                    .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
                let probe_addr = SocketAddr::new(probe_ip, spec.bind_port);
                let deadline = Instant::now() + Duration::from_secs(6);
                while Instant::now() < deadline {
                    if let Ok(Some(status)) = child.try_wait() {
                        let stderr = read_child_stderr(&mut child);
                        let detail = if stderr.is_empty() {
                            format!("ssh exited with {status}")
                        } else {
                            stderr
                        };
                        return Err(detail);
                    }
                    if TcpStream::connect_timeout(&probe_addr, Duration::from_millis(120)).is_ok() {
                        return Ok(Self {
                            spec,
                            pid,
                            child: Arc::new(Mutex::new(Some(child))),
                        });
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                let _ = child.kill();
                let _ = child.wait();
                let stderr = read_child_stderr(&mut child);
                Err(if stderr.is_empty() {
                    format!(
                        "Timed out waiting for local listener on {}:{}",
                        spec.bind_host, spec.bind_port
                    )
                } else {
                    stderr
                })
            }
            TunnelKind::Remote => {
                // Verify `ExitOnForwardFailure` does not immediately fail the remote bind.
                let deadline = Instant::now() + Duration::from_millis(1200);
                while Instant::now() < deadline {
                    if let Ok(Some(status)) = child.try_wait() {
                        let stderr = read_child_stderr(&mut child);
                        let detail = if stderr.is_empty() {
                            format!("ssh remote forward exited with {status}")
                        } else {
                            stderr
                        };
                        return Err(detail);
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
                Ok(Self {
                    spec,
                    pid,
                    child: Arc::new(Mutex::new(Some(child))),
                })
            }
        }
    }

    /// Checks whether the underlying tunnel process is still running.
    /// Returns `Ok(true)` if alive, or `Err(reason)` if it exited unexpectedly.
    pub fn check_alive(&self) -> Result<bool, String> {
        let Ok(mut guard) = self.child.lock() else {
            return Ok(false);
        };
        let Some(child) = guard.as_mut() else {
            return Ok(false);
        };
        match child.try_wait() {
            Ok(None) => Ok(true),
            Ok(Some(status)) => {
                let stderr = read_child_stderr(child);
                *guard = None;
                Err(if stderr.is_empty() {
                    format!("Tunnel exited ({status})")
                } else {
                    stderr
                })
            }
            Err(err) => Err(format!("Tunnel status check failed: {err}")),
        }
    }

    /// Cleanly terminates and reaps the tunnel process.
    pub fn stop(&self) {
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ActiveTunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_child_stderr(child: &mut Child) -> String {
    let mut buf = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut buf);
    }
    buf.trim().lines().last().unwrap_or("").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_conflict_is_detected_before_spawning_ssh() {
        let occupied = TcpListener::bind(("127.0.0.1", 0)).expect("bind occupied port");
        let port = occupied.local_addr().unwrap().port();
        let host = SshHost {
            host: "127.0.0.1".into(),
            port: 22,
            user: "nobody".into(),
            identity: std::path::PathBuf::new(),
            known_hosts: std::path::PathBuf::new(),
            passphrase: None,
            password: None,
        };
        let err = ActiveTunnel::start(
            &host,
            TunnelSpec {
                kind: TunnelKind::Local,
                bind_host: "127.0.0.1".into(),
                bind_port: port,
                target_host: "127.0.0.1".into(),
                target_port: 8080,
            },
        )
        .err()
        .expect("occupied local port must return error");
        assert!(
            err.contains("already in use"),
            "expected port conflict error, got: {err}"
        );
        drop(occupied);
    }
}
