//! Constant-time per-agent bearer token registry for /_internal/mcp/agents.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};

use crate::agents::{McpSessionEndpoint, ToolPolicy};

use super::group_policy::ToolFilter;

/// Security binding associated with one per-agent MCP bearer token.
#[derive(Debug, Clone)]
pub struct AgentMcpBinding {
    pub agent_id: String,
    pub filter: ToolFilter,
    pub tool_policy: ToolPolicy,
}

#[derive(Clone)]
struct StoredTokenEntry {
    token_hash: [u8; 32],
    binding: AgentMcpBinding,
}

/// Issues and validates cryptographically random per-agent bearer tokens for `/_internal/mcp/agents`.
///
/// Providers declaring `supports_native_paseo_tools() == true` MUST skip token issuance.
pub struct ToolCatalogTokenRegistry {
    by_agent: Mutex<HashMap<String, StoredTokenEntry>>,
    staged_by_agent: Mutex<HashMap<String, StoredTokenEntry>>,
}

impl Default for ToolCatalogTokenRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolCatalogTokenRegistry {
    pub fn new() -> Self {
        Self {
            by_agent: Mutex::new(HashMap::new()),
            staged_by_agent: Mutex::new(HashMap::new()),
        }
    }

    fn build_token_entry(
        agent_id: &str,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
        endpoint_url: &str,
    ) -> Option<(StoredTokenEntry, McpSessionEndpoint)> {
        let mut raw = [0u8; 32];
        if let Err(err) = getrandom::fill(&mut raw) {
            eprintln!("[tool_catalog] OS CSPRNG failed while issuing MCP token: {err}");
            return None;
        }
        let token = format!("lyrel_mcp_{}", URL_SAFE_NO_PAD.encode(raw));
        let token_hash = hash_token(&token);
        let binding = AgentMcpBinding {
            agent_id: agent_id.to_owned(),
            filter,
            tool_policy,
        };
        Some((
            StoredTokenEntry {
                token_hash,
                binding,
            },
            McpSessionEndpoint {
                url: endpoint_url.to_owned(),
                token,
            },
        ))
    }

    /// Stages a candidate MCP token for `agent_id` WITHOUT overwriting or revoking the
    /// currently active token in `by_agent`, so a failed provider switch leaves the
    /// surviving session's token intact.
    pub fn issue_staged_for_agent(
        &self,
        agent_id: &str,
        supports_native_paseo_tools: bool,
        filter: ToolFilter,
        tool_policy: ToolPolicy,
        endpoint_url: &str,
    ) -> Option<McpSessionEndpoint> {
        if supports_native_paseo_tools || !filter.paseo_tools {
            self.discard_staged_agent(agent_id);
            return None;
        }
        let Some((entry, endpoint)) =
            Self::build_token_entry(agent_id, filter, tool_policy, endpoint_url)
        else {
            self.discard_staged_agent(agent_id);
            return None;
        };
        let mut guard = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.insert(agent_id.to_owned(), entry);
        Some(endpoint)
    }

    /// Promotes a previously staged token for `agent_id` to become the active binding.
    pub fn commit_staged_agent(&self, agent_id: &str) {
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
        if let Some(entry) = staged {
            self.by_agent
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(agent_id.to_owned(), entry);
        }
    }

    /// Discards any unpromoted staged token for `agent_id` without altering `by_agent`.
    pub fn discard_staged_agent(&self, agent_id: &str) {
        self.staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id);
    }

    /// Looks up an agent binding using constant-time SHA-256 digest comparison across all tokens.
    pub fn lookup_constant_time(&self, candidate_token: &str) -> Option<AgentMcpBinding> {
        let candidate_hash = hash_token(candidate_token);
        let guard = self.by_agent.lock().unwrap_or_else(|e| e.into_inner());
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut matched: Option<AgentMcpBinding> = None;
        for entry in guard.values().chain(staged.values()) {
            let eq = constant_time_eq(&entry.token_hash, &candidate_hash);
            if eq {
                matched = Some(entry.binding.clone());
            }
        }
        matched
    }

    /// Revokes any MCP bearer token held by `agent_id`.
    pub fn revoke_agent(&self, agent_id: &str) -> bool {
        let active = self
            .by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id)
            .is_some();
        let staged = self
            .staged_by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent_id)
            .is_some();
        active || staged
    }

    /// Returns the number of currently active per-agent MCP tokens.
    pub fn active_count(&self) -> usize {
        self.by_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }
}

fn hash_token(token: &str) -> [u8; 32] {
    let digest = Sha256::digest(token.as_bytes());
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
