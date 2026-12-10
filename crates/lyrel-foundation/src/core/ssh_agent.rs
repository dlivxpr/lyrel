//! Read-only local SSH Agent probing via the standard SSH Agent protocol
//! (`draft-miller-ssh-agent`).
//!
//! Queries only loaded public key metadata (`SSH_AGENTC_REQUEST_IDENTITIES = 11`
//! -> `SSH_AGENT_IDENTITIES_ANSWER = 12`). Never accesses private key material
//! and enforces a bounded timeout so a wedged pipe or socket never stalls callers.

use std::io::{Read, Write};
use std::time::Duration;

use base64::Engine as _;
use sha2::{Digest as _, Sha256};

const SSH_AGENT_FAILURE: u8 = 5;
const SSH_AGENTC_REQUEST_IDENTITIES: u8 = 11;
const SSH_AGENT_IDENTITIES_ANSWER: u8 = 12;

/// Request frame for `SSH_AGENTC_REQUEST_IDENTITIES`: 4-byte length (1) + type (11).
const REQUEST_IDENTITIES_FRAME: [u8; 5] = [0, 0, 0, 1, SSH_AGENTC_REQUEST_IDENTITIES];

/// Upper bound on an SSH agent response payload to prevent OOM on malformed frames.
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum time a local probe may block waiting on a wedged agent pipe or socket.
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(windows)]
const DEFAULT_WINDOWS_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Read-only public metadata for one key loaded in the local SSH Agent.
///
/// Never carries private key material and is only queried when the user
/// explicitly authorizes local SSH Agent status inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshAgentKey {
    pub algorithm: String,
    pub fingerprint: String,
    pub comment: String,
}

/// Alias matching the naming used in daemon SSH auth metadata.
pub type SshAgentKeyInfo = SshAgentKey;

/// Live status of the local SSH Agent socket / named pipe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshAgentStatus {
    Unavailable {
        endpoint: String,
        reason: String,
    },
    Connected {
        endpoint: String,
        keys: Vec<SshAgentKey>,
    },
}

impl SshAgentStatus {
    /// Compact non-secret summary suitable for redacted Debug Info.
    pub fn summary(&self) -> String {
        match self {
            Self::Connected { endpoint, keys } => {
                format!("connected ({endpoint}, {} key(s) loaded)", keys.len())
            }
            Self::Unavailable { endpoint, reason } => {
                if endpoint.is_empty() {
                    format!("unavailable ({reason})")
                } else {
                    format!("unavailable ({endpoint}: {reason})")
                }
            }
        }
    }
}

/// Resolve the local SSH Agent endpoint (`SSH_AUTH_SOCK` on Unix, or
/// `SSH_AUTH_SOCK` falling back to the OpenSSH Windows named pipe).
pub fn default_ssh_agent_endpoint() -> Option<String> {
    #[cfg(unix)]
    {
        std::env::var("SSH_AUTH_SOCK")
            .ok()
            .filter(|v| !v.trim().is_empty())
    }
    #[cfg(windows)]
    {
        Some(
            std::env::var("SSH_AUTH_SOCK")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_WINDOWS_PIPE.to_string()),
        )
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

/// Probe the local SSH Agent for loaded public keys (read-only, blocking with
/// a 2-second timeout).
pub fn probe_local_ssh_agent() -> SshAgentStatus {
    probe_ssh_agent_at(default_ssh_agent_endpoint())
}

/// Probe a specific SSH Agent endpoint (socket path on Unix, named pipe on Windows).
pub fn probe_ssh_agent_at(endpoint: Option<String>) -> SshAgentStatus {
    let Some(endpoint) = endpoint.filter(|s| !s.trim().is_empty()) else {
        return SshAgentStatus::Unavailable {
            endpoint: String::new(),
            reason: "SSH_AUTH_SOCK is not set".to_string(),
        };
    };

    #[cfg(unix)]
    {
        probe_unix_socket(&endpoint)
    }
    #[cfg(windows)]
    {
        probe_windows_pipe_with_timeout(&endpoint)
    }
    #[cfg(not(any(unix, windows)))]
    {
        SshAgentStatus::Unavailable {
            endpoint,
            reason: "SSH agent probing is not supported on this platform".to_string(),
        }
    }
}

#[cfg(unix)]
fn probe_unix_socket(endpoint: &str) -> SshAgentStatus {
    use std::os::unix::net::UnixStream;

    let mut stream = match UnixStream::connect(endpoint) {
        Ok(s) => s,
        Err(e) => {
            return SshAgentStatus::Unavailable {
                endpoint: endpoint.to_string(),
                reason: e.to_string(),
            };
        }
    };

    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));

    match exchange_identities(&mut stream) {
        Ok(keys) => SshAgentStatus::Connected {
            endpoint: endpoint.to_string(),
            keys,
        },
        Err(reason) => SshAgentStatus::Unavailable {
            endpoint: endpoint.to_string(),
            reason,
        },
    }
}

#[cfg(windows)]
fn probe_windows_pipe_with_timeout(endpoint: &str) -> SshAgentStatus {
    use std::sync::mpsc;

    let endpoint_owned = endpoint.to_string();
    let (tx, rx) = mpsc::channel();
    let worker_endpoint = endpoint_owned.clone();

    let spawn_result = std::thread::Builder::new()
        .name("ssh-agent-probe".to_string())
        .spawn(move || {
            let status = probe_windows_pipe(&worker_endpoint);
            let _ = tx.send(status);
        });

    if let Err(e) = spawn_result {
        return SshAgentStatus::Unavailable {
            endpoint: endpoint_owned,
            reason: format!("failed to spawn probe thread: {e}"),
        };
    }

    match rx.recv_timeout(PROBE_TIMEOUT) {
        Ok(status) => status,
        Err(mpsc::RecvTimeoutError::Timeout) => SshAgentStatus::Unavailable {
            endpoint: endpoint_owned,
            reason: "SSH agent timed out after 2s".to_string(),
        },
        Err(mpsc::RecvTimeoutError::Disconnected) => SshAgentStatus::Unavailable {
            endpoint: endpoint_owned,
            reason: "SSH agent probe worker exited unexpectedly".to_string(),
        },
    }
}

#[cfg(windows)]
fn probe_windows_pipe(endpoint: &str) -> SshAgentStatus {
    let mut pipe = match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(endpoint)
    {
        Ok(f) => f,
        Err(e) => {
            return SshAgentStatus::Unavailable {
                endpoint: endpoint.to_string(),
                reason: e.to_string(),
            };
        }
    };

    match exchange_identities(&mut pipe) {
        Ok(keys) => SshAgentStatus::Connected {
            endpoint: endpoint.to_string(),
            keys,
        },
        Err(reason) => SshAgentStatus::Unavailable {
            endpoint: endpoint.to_string(),
            reason,
        },
    }
}

/// Send `SSH_AGENTC_REQUEST_IDENTITIES` over `stream` and parse the reply frame.
fn exchange_identities<S: Read + Write>(stream: &mut S) -> Result<Vec<SshAgentKey>, String> {
    stream
        .write_all(&REQUEST_IDENTITIES_FRAME)
        .map_err(|e| format!("failed to write request: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("failed to flush request: {e}"))?;

    let mut len_buf = [0u8; 4];
    stream
        .read_exact(&mut len_buf)
        .map_err(|e| format!("failed to read response length: {e}"))?;
    let payload_len = u32::from_be_bytes(len_buf) as usize;

    if payload_len == 0 {
        return Err("empty response from SSH agent".to_string());
    }
    if payload_len > MAX_RESPONSE_BYTES {
        return Err(format!(
            "SSH agent response too large ({payload_len} bytes)"
        ));
    }

    let mut payload = vec![0u8; payload_len];
    stream
        .read_exact(&mut payload)
        .map_err(|e| format!("failed to read response payload: {e}"))?;

    parse_identities_answer(&payload)
}

/// Parse the payload (excluding the 4-byte framing length) of an
/// `SSH_AGENT_IDENTITIES_ANSWER` (`type = 12`) message.
fn parse_identities_answer(payload: &[u8]) -> Result<Vec<SshAgentKey>, String> {
    let (&msg_type, mut cursor) = payload
        .split_first()
        .ok_or_else(|| "empty SSH agent payload".to_string())?;

    if msg_type == SSH_AGENT_FAILURE {
        return Err("SSH agent returned failure".to_string());
    }
    if msg_type != SSH_AGENT_IDENTITIES_ANSWER {
        return Err(format!("unexpected SSH agent message type: {msg_type}"));
    }

    let nkeys = read_u32(&mut cursor)? as usize;
    // Each key entry requires at least two 4-byte length prefixes (blob + comment).
    if nkeys > cursor.len() / 8 {
        return Err(format!(
            "truncated SSH agent response: header claims {nkeys} key(s)"
        ));
    }

    let mut keys = Vec::with_capacity(nkeys);
    for _ in 0..nkeys {
        let key_blob = read_ssh_string(&mut cursor)?;
        let comment_bytes = read_ssh_string(&mut cursor)?;

        let algorithm = parse_key_algorithm(key_blob)?;
        let fingerprint = compute_sha256_fingerprint(key_blob);
        let comment = String::from_utf8_lossy(comment_bytes).into_owned();

        keys.push(SshAgentKey {
            algorithm,
            fingerprint,
            comment,
        });
    }

    Ok(keys)
}

fn read_u32(cursor: &mut &[u8]) -> Result<u32, String> {
    if cursor.len() < 4 {
        return Err("truncated u32 in SSH agent message".to_string());
    }
    let (head, rest) = cursor.split_at(4);
    *cursor = rest;
    Ok(u32::from_be_bytes([head[0], head[1], head[2], head[3]]))
}

fn read_ssh_string<'a>(cursor: &mut &'a [u8]) -> Result<&'a [u8], String> {
    let len = read_u32(cursor)? as usize;
    if cursor.len() < len {
        return Err("truncated string in SSH agent message".to_string());
    }
    let (data, rest) = cursor.split_at(len);
    *cursor = rest;
    Ok(data)
}

/// Extract the leading SSH algorithm name string from a wire-format public key blob.
fn parse_key_algorithm(key_blob: &[u8]) -> Result<String, String> {
    let mut cursor = key_blob;
    let alg_bytes = read_ssh_string(&mut cursor)?;
    if alg_bytes.is_empty() {
        return Err("empty key algorithm in SSH agent key blob".to_string());
    }
    Ok(String::from_utf8_lossy(alg_bytes).into_owned())
}

/// Compute the OpenSSH `SHA256:<base64-no-pad>` fingerprint of a wire-format key blob.
fn compute_sha256_fingerprint(key_blob: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key_blob);
    let digest = hasher.finalize();
    let encoded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest);
    format!("SHA256:{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_ssh_string(buf: &mut Vec<u8>, data: &[u8]) {
        buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
        buf.extend_from_slice(data);
    }

    fn build_identities_payload(entries: &[(&[u8], &str)]) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.push(SSH_AGENT_IDENTITIES_ANSWER);
        payload.extend_from_slice(&(entries.len() as u32).to_be_bytes());
        for (blob, comment) in entries {
            push_ssh_string(&mut payload, blob);
            push_ssh_string(&mut payload, comment.as_bytes());
        }
        payload
    }

    #[test]
    fn parse_identities_answer_decodes_keys_and_sha256_fingerprint() {
        let mut ed25519_blob = Vec::new();
        push_ssh_string(&mut ed25519_blob, b"ssh-ed25519");
        push_ssh_string(&mut ed25519_blob, &[0x42u8; 32]);

        let mut rsa_blob = Vec::new();
        push_ssh_string(&mut rsa_blob, b"ssh-rsa");
        push_ssh_string(&mut rsa_blob, &[0x01, 0x00, 0x01]);
        push_ssh_string(&mut rsa_blob, &[0xABu8; 16]);

        let payload = build_identities_payload(&[(&ed25519_blob, "dev@laptop"), (&rsa_blob, "")]);

        let keys = parse_identities_answer(&payload).expect("valid identities answer");
        assert_eq!(keys.len(), 2);

        assert_eq!(keys[0].algorithm, "ssh-ed25519");
        assert_eq!(keys[0].comment, "dev@laptop");
        assert_eq!(
            keys[0].fingerprint,
            compute_sha256_fingerprint(&ed25519_blob)
        );
        assert!(keys[0].fingerprint.starts_with("SHA256:"));
        assert!(!keys[0].fingerprint.ends_with('='));

        assert_eq!(keys[1].algorithm, "ssh-rsa");
        assert_eq!(keys[1].comment, "");
        assert_eq!(keys[1].fingerprint, compute_sha256_fingerprint(&rsa_blob));

        let empty_payload = build_identities_payload(&[]);
        assert_eq!(parse_identities_answer(&empty_payload).unwrap(), Vec::new());
    }

    #[test]
    fn parse_identities_answer_rejects_failure_and_malformed_packets() {
        assert!(parse_identities_answer(&[]).is_err());
        assert!(parse_identities_answer(&[SSH_AGENT_FAILURE]).is_err());
        assert!(parse_identities_answer(&[99, 0, 0, 0, 0]).is_err());

        // Truncated nkeys count.
        assert!(parse_identities_answer(&[SSH_AGENT_IDENTITIES_ANSWER, 0, 0]).is_err());

        // Claims 100 keys with no body.
        let mut bogus_count = vec![SSH_AGENT_IDENTITIES_ANSWER];
        bogus_count.extend_from_slice(&100u32.to_be_bytes());
        assert!(parse_identities_answer(&bogus_count).is_err());

        // Key blob length exceeds remaining bytes.
        let mut truncated_blob = vec![SSH_AGENT_IDENTITIES_ANSWER];
        truncated_blob.extend_from_slice(&1u32.to_be_bytes());
        truncated_blob.extend_from_slice(&64u32.to_be_bytes());
        truncated_blob.extend_from_slice(b"short");
        assert!(parse_identities_answer(&truncated_blob).is_err());
    }

    #[test]
    fn probe_ssh_agent_at_handles_missing_and_nonexistent_endpoint() {
        let missing = probe_ssh_agent_at(None);
        assert!(matches!(missing, SshAgentStatus::Unavailable { .. }));
        assert!(missing.summary().contains("unavailable"));

        let bogus = probe_ssh_agent_at(Some(
            r"\\.\pipe\lyrel-nonexistent-ssh-agent-test-pipe".to_string(),
        ));
        assert!(matches!(bogus, SshAgentStatus::Unavailable { .. }));

        let connected = SshAgentStatus::Connected {
            endpoint: "/tmp/agent.sock".to_string(),
            keys: vec![SshAgentKey {
                algorithm: "ssh-ed25519".to_string(),
                fingerprint: "SHA256:abc123".to_string(),
                comment: "dev@laptop".to_string(),
            }],
        };
        assert_eq!(
            connected.summary(),
            "connected (/tmp/agent.sock, 1 key(s) loaded)"
        );
    }
}
