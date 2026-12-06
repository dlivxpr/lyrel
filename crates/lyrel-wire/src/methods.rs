//! Single-table `methods!` descriptor shared by `lyrel-runtime`, `lyrel-cli`, and MCP.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Four-way permission separation shared across runtime, CLI, and MCP (ADR-0011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScope {
    ReadStatus,
    DeliverInbox,
    MutateWorkspace,
    InjectPty,
}

impl PermissionScope {
    pub const ALL: [Self; 4] = [
        Self::ReadStatus,
        Self::DeliverInbox,
        Self::MutateWorkspace,
        Self::InjectPty,
    ];

    pub const DEFAULT_MCP: [Self; 2] = [Self::ReadStatus, Self::DeliverInbox];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadStatus => "read_status",
            Self::DeliverInbox => "deliver_inbox",
            Self::MutateWorkspace => "mutate_workspace",
            Self::InjectPty => "inject_pty",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim() {
            "read_status" => Some(Self::ReadStatus),
            "deliver_inbox" => Some(Self::DeliverInbox),
            "mutate_workspace" => Some(Self::MutateWorkspace),
            "inject_pty" => Some(Self::InjectPty),
            _ => None,
        }
    }
}

/// Idempotency contract for a runtime RPC method.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Idempotency {
    ReadOnly,
    OpId,
    None,
}

/// Compile-time method entry produced by [`methods!`].
#[derive(Debug, Clone, Copy)]
pub struct MethodEntry {
    pub name: &'static str,
    pub summary: &'static str,
    pub capabilities: &'static [&'static str],
    pub permissions: &'static [PermissionScope],
    pub idempotency: Idempotency,
    pub params_schema: fn() -> Value,
    pub result_schema: fn() -> Value,
}

impl MethodEntry {
    pub fn to_descriptor(&self) -> MethodDescriptor {
        MethodDescriptor {
            name: self.name.to_owned(),
            summary: self.summary.to_owned(),
            capabilities: self.capabilities.iter().map(|s| (*s).to_owned()).collect(),
            permissions: self.permissions.to_vec(),
            idempotency: self.idempotency,
            params_schema: (self.params_schema)(),
            result_schema: (self.result_schema)(),
        }
    }
}

/// Wire-serializable self-describing method metadata returned by `api.list` / `api.describe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MethodDescriptor {
    pub name: String,
    pub summary: String,
    pub capabilities: Vec<String>,
    pub permissions: Vec<PermissionScope>,
    pub idempotency: Idempotency,
    pub params_schema: Value,
    pub result_schema: Value,
}

/// Live runtime API catalog returned by `api.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApiCatalog {
    pub protocol_version: u16,
    pub capabilities: Vec<String>,
    pub methods: Vec<MethodDescriptor>,
}

/// Single-table macro declaring all Next runtime RPC methods, capabilities,
/// permission scopes, `op_id` idempotency metadata, and JSON schemas.
#[macro_export]
macro_rules! methods {
    (
        $(
            $name:literal => {
                summary: $summary:literal,
                capabilities: [$($cap:literal),* $(,)?],
                permissions: [$($perm:expr),* $(,)?],
                idempotency: $idempotency:expr,
                params: $params:expr,
                result: $result:expr $(,)?
            }
        ),* $(,)?
    ) => {
        pub const METHODS: &[$crate::methods::MethodEntry] = &[
            $(
                $crate::methods::MethodEntry {
                    name: $name,
                    summary: $summary,
                    capabilities: &[$($cap),*],
                    permissions: &[$($perm),*],
                    idempotency: $idempotency,
                    params_schema: || $params,
                    result_schema: || $result,
                },
            )*
        ];
    };
}

methods! {
    "api.list" => {
        summary: "List live Next runtime methods, capabilities, permission scopes, and idempotency metadata",
        capabilities: ["v3", "api"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["protocol_version", "capabilities", "methods"],
            "properties": {
                "protocol_version": { "type": "integer" },
                "capabilities": { "type": "array", "items": { "type": "string" } },
                "methods": { "type": "array", "items": { "type": "object" } }
            }
        }),
    },
    "api.describe" => {
        summary: "Describe a single Next runtime method with its capabilities, permissions, idempotency, and JSON schemas",
        capabilities: ["v3", "api"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["method"],
            "properties": {
                "method": { "type": "string" }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["name", "summary", "capabilities", "permissions", "idempotency", "params_schema", "result_schema"]
        }),
    },
    "terminal.list" => {
        summary: "List active and draining Next terminals owned by this runtime",
        capabilities: ["v3", "terminal"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        result: json!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["id", "generation"]
            }
        }),
    },
    "terminal.open" => {
        summary: "Launch a new Next terminal managed by a dedicated Holder",
        capabilities: ["v3", "terminal"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["argv", "size"],
            "properties": {
                "argv": { "type": "array", "items": { "type": "string" } },
                "cwd": { "type": ["string", "null"] },
                "size": {
                    "type": "object",
                    "required": ["cols", "rows"],
                    "properties": {
                        "cols": { "type": "integer" },
                        "rows": { "type": "integer" }
                    }
                }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["id", "generation"]
        }),
    },
    "workspace.list" => {
        summary: "List workspaces owned by this host runtime",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        result: json!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["workspace_id", "owner_host", "layout_rev", "block_count"]
            }
        }),
    },
    "workspace.snapshot" => {
        summary: "Fetch the authoritative Block layout tree and layout_rev for a workspace",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["workspace_id"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["workspace_id", "owner_host", "layout_rev", "root", "blocks"]
        }),
    },
    "workspace.split_block" => {
        summary: "Atomically split an anchor Block (or create the root Block) guarded by expected_layout_rev and op_id",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id", "expected_layout_rev", "new_block_id", "block", "axis", "first"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" },
                "expected_layout_rev": { "type": "integer", "minimum": 0 },
                "anchor": { "type": ["string", "null"], "format": "uuid" },
                "new_block_id": { "type": "string", "format": "uuid" },
                "block": { "type": "object" },
                "axis": { "type": "string", "enum": ["horizontal", "vertical"] },
                "first": { "type": "boolean" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["op_id", "workspace_id", "outcome", "layout_rev"]
        }),
    },
    "workspace.move_block" => {
        summary: "Atomically move an existing Block relative to an anchor Block guarded by expected_layout_rev and op_id",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id", "expected_layout_rev", "block_id", "anchor", "axis", "first"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" },
                "expected_layout_rev": { "type": "integer", "minimum": 0 },
                "block_id": { "type": "string", "format": "uuid" },
                "anchor": { "type": "string", "format": "uuid" },
                "axis": { "type": "string", "enum": ["horizontal", "vertical"] },
                "first": { "type": "boolean" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["op_id", "workspace_id", "outcome", "layout_rev"]
        }),
    },
    "workspace.close_block_leaf" => {
        summary: "Atomically close a Block leaf guarded by expected_layout_rev and op_id",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id", "expected_layout_rev", "block_id"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" },
                "expected_layout_rev": { "type": "integer", "minimum": 0 },
                "block_id": { "type": "string", "format": "uuid" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["op_id", "workspace_id", "outcome", "layout_rev"]
        }),
    },
    "workspace.receipt" => {
        summary: "Retrieve the stored receipt for a previously submitted op_id",
        capabilities: ["v3", "workspace"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": ["object", "null"],
            "properties": {
                "op_id": { "type": "string", "format": "uuid" },
                "workspace_id": { "type": "string", "format": "uuid" },
                "outcome": { "type": "object" },
                "layout_rev": { "type": "integer" }
            }
        }),
    },
    "inbox.deliver" => {
        summary: "Deliver a structured report to a target Block's bounded FIFO Inbox with authenticated sender identity",
        capabilities: ["v3", "agent", "inbox"],
        permissions: [PermissionScope::DeliverInbox],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["target_block", "body"],
            "properties": {
                "target_block": { "type": "string", "format": "uuid" },
                "body": { "type": "string" },
                "kind": { "type": ["string", "null"] },
                "metadata": { "type": ["object", "null"] }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["message_id", "dropped_count", "sender"]
        }),
    },
    "inbox.read" => {
        summary: "Read (peek or one-shot consume) messages from a Block's Inbox",
        capabilities: ["v3", "agent", "inbox"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["block_id"],
            "properties": {
                "block_id": { "type": "string", "format": "uuid" },
                "consume": { "type": "boolean" },
                "limit": { "type": ["integer", "null"], "minimum": 1 }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["block_id", "messages", "dropped_count", "total_bytes"]
        }),
    },
    "inbox.ack" => {
        summary: "Explicitly acknowledge and remove messages from a Block's Inbox",
        capabilities: ["v3", "agent", "inbox"],
        permissions: [PermissionScope::DeliverInbox],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["block_id"],
            "properties": {
                "block_id": { "type": "string", "format": "uuid" },
                "message_ids": { "type": "array", "items": { "type": "integer" } },
                "up_to_id": { "type": ["integer", "null"] }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["acked", "remaining"]
        }),
    },
    "agent.send" => {
        summary: "Deliver a report to Inbox (default), safe TSP/editable draft, or fail-closed authorized PTY injection",
        capabilities: ["v3", "agent", "inbox"],
        permissions: [PermissionScope::DeliverInbox],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["target_block", "text"],
            "properties": {
                "target_block": { "type": "string", "format": "uuid" },
                "text": { "type": "string" },
                "mode": { "type": "object" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["outcome"]
        }),
    },
    "agent.pty_token.grant" => {
        summary: "Grant a revocable scoped PTY injection authorization token (Block or Workspace, optional TTL)",
        capabilities: ["v3", "agent", "pty-auth"],
        permissions: [PermissionScope::InjectPty],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["scope"],
            "properties": {
                "scope": { "type": "object" },
                "ttl_secs": { "type": ["integer", "null"], "minimum": 1 }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["token_id", "secret", "scope"]
        }),
    },
    "agent.pty_token.revoke" => {
        summary: "Revoke a previously issued PTY injection authorization token",
        capabilities: ["v3", "agent", "pty-auth"],
        permissions: [PermissionScope::InjectPty],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["token_id"],
            "properties": {
                "token_id": { "type": "string", "format": "uuid" }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["revoked"]
        }),
    },
    "agent.pty_confirm.respond" => {
        summary: "Controller window response approving or denying a live PTY injection confirmation",
        capabilities: ["v3", "agent", "pty-auth"],
        permissions: [PermissionScope::InjectPty],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["confirm_id", "approved"],
            "properties": {
                "confirm_id": { "type": "string", "format": "uuid" },
                "approved": { "type": "boolean" }
            },
            "additionalProperties": false
        }),
        result: json!({
            "type": "object",
            "required": ["confirm_id", "approved"]
        }),
    },
    "agent.hook" => {
        summary: "Report an agent hook lifecycle update (precedence: osc7501 > hook > osc133)",
        capabilities: ["v3", "agent", "wait"],
        permissions: [PermissionScope::DeliverInbox],
        idempotency: Idempotency::None,
        params: json!({
            "type": "object",
            "required": ["block_id", "state"],
            "properties": {
                "block_id": { "type": "string", "format": "uuid" },
                "state": { "type": "string" },
                "message": { "type": ["string", "null"] },
                "exit_code": { "type": ["integer", "null"] },
                "turn_completed": { "type": "boolean" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["block_id", "state", "task_gen", "source", "observed_at", "freshness", "cursor"]
        }),
    },
    "agent.wait" => {
        summary: "Atomically return a Block's lifecycle state snapshot plus subsequent event cursor",
        capabilities: ["v3", "agent", "wait"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["block_id"],
            "properties": {
                "block_id": { "type": "string", "format": "uuid" },
                "since_cursor": { "type": ["integer", "null"] },
                "timeout_ms": { "type": "integer", "minimum": 0 },
                "filter": { "type": "array", "items": { "type": "string" } }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["snapshot", "events", "cursor", "timed_out"]
        }),
    },
    "agent.list" => {
        summary: "List unified lifecycle snapshots for all tracked Blocks in this runtime",
        capabilities: ["v3", "agent", "wait"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        result: json!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["block_id", "state", "task_gen", "source", "observed_at", "freshness", "cursor"]
            }
        }),
    },
    "agent.resume_status" => {
        summary: "Inspect verified dual-stack OSC 7577 resume record and live-Holder skip decision for a terminal",
        capabilities: ["v3", "agent", "resume"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        params: json!({
            "type": "object",
            "required": ["terminal"],
            "properties": {
                "terminal": { "type": "object", "required": ["id", "generation"] }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["terminal", "verified", "decision"]
        }),
    },
}

pub fn list() -> Vec<MethodDescriptor> {
    METHODS.iter().map(MethodEntry::to_descriptor).collect()
}

pub fn describe(name: &str) -> Option<MethodDescriptor> {
    METHODS
        .iter()
        .find(|entry| entry.name == name)
        .map(MethodEntry::to_descriptor)
}

pub fn default_capabilities() -> Vec<String> {
    vec![
        "v3".into(),
        "v2-fallback".into(),
        "surface-v3".into(),
        "api".into(),
        "terminal".into(),
        "workspace".into(),
        "agent".into(),
        "inbox".into(),
        "wait".into(),
        "pty-auth".into(),
        "resume".into(),
    ]
}

pub fn openrpc_document(protocol_version: u16, capabilities: &[String]) -> Value {
    let methods: Vec<Value> = list()
        .into_iter()
        .map(|method| {
            json!({
                "name": method.name,
                "summary": method.summary,
                "x-capabilities": method.capabilities,
                "x-permissions": method.permissions,
                "x-idempotency": method.idempotency,
                "params": [{
                    "name": "params",
                    "required": true,
                    "schema": method.params_schema,
                }],
                "result": {
                    "name": "result",
                    "schema": method.result_schema,
                },
            })
        })
        .collect();
    json!({
        "openrpc": "1.3.2",
        "info": {
            "title": "Lyrel Next Runtime API",
            "version": format!("v{protocol_version}"),
        },
        "x-protocol-version": protocol_version,
        "x-capabilities": capabilities,
        "methods": methods,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn methods_table_exposes_unique_names_permissions_and_op_id_metadata() {
        let all = list();
        assert!(all.len() >= 8);
        let mut names = std::collections::HashSet::new();
        for method in &all {
            assert!(names.insert(method.name.clone()), "duplicate method {}", method.name);
            assert!(!method.capabilities.is_empty());
            assert!(!method.permissions.is_empty());
        }
        let split = describe("workspace.split_block").expect("workspace.split_block");
        assert_eq!(split.idempotency, Idempotency::OpId);
        assert_eq!(split.permissions, vec![PermissionScope::MutateWorkspace]);
        assert!(split.capabilities.contains(&"workspace".to_owned()));

        let api_list = describe("api.list").expect("api.list");
        assert_eq!(api_list.idempotency, Idempotency::ReadOnly);
        assert_eq!(api_list.permissions, vec![PermissionScope::ReadStatus]);

        assert!(describe("nonexistent.method").is_none());
    }
}
