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
    /// Whether `lyrel mcp` advertises and dispatches this method. Methods that
    /// must stay out of MCP tool surfaces (e.g. `patch.apply`, reserved for
    /// desktop Patch Approval Cards and `lyrel api`) set this to `false` while
    /// remaining in the canonical table (ADR-0016).
    pub mcp_exposed: bool,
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

/// Single-table macro declaring all Lyrel runtime RPC methods, capabilities,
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
                mcp: $mcp:expr,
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
                    mcp_exposed: $mcp,
                    params_schema: || $params,
                    result_schema: || $result,
                },
            )*
        ];
    };
}

methods! {
    "api.list" => {
        summary: "List live Lyrel runtime methods, capabilities, permission scopes, and idempotency metadata",
        capabilities: ["v3", "api"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        mcp: true,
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
        summary: "Describe a single Lyrel runtime method with its capabilities, permissions, idempotency, and JSON schemas",
        capabilities: ["v3", "api"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        mcp: true,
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
        summary: "List active and draining terminals owned by this runtime",
        capabilities: ["terminal"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        mcp: true,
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
        mcp: true,
        params: json!({
            "type": "object",
            "required": ["argv", "size"],
            "properties": {
                "argv": { "type": "array", "items": { "type": "string" } },
                "cwd": { "type": ["string", "null"] },
                "disk_history": { "type": ["boolean", "null"] },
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
    "workspace.update_block" => {
        summary: "Optimistically update a non-terminal Block's payload/state guarded by optional expected_block_rev and op_id",
        capabilities: ["v4", "workspace"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        mcp: true,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id", "expected_layout_rev", "block_id", "block"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" },
                "expected_layout_rev": { "type": "integer", "minimum": 0 },
                "block_id": { "type": "string", "format": "uuid" },
                "expected_block_rev": { "type": ["integer", "null"], "minimum": 0 },
                "block": { "type": "object" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["op_id", "workspace_id", "outcome", "layout_rev"]
        }),
    },
    "workspace.resize_split" => {
        summary: "Update the split ratio (in basis points) of an authoritative workspace split node",
        capabilities: ["v4", "workspace"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        mcp: true,
        params: json!({
            "type": "object",
            "required": ["workspace_id", "op_id", "expected_layout_rev", "path", "ratio_bps"],
            "properties": {
                "workspace_id": { "type": "string", "format": "uuid" },
                "op_id": { "type": "string", "format": "uuid" },
                "expected_layout_rev": { "type": "integer", "minimum": 0 },
                "path": { "type": "array", "items": { "type": "boolean" } },
                "ratio_bps": { "type": "integer", "minimum": 1500, "maximum": 8500 }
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        mcp: true,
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
        summary: "List unified lifecycle snapshots for tracked Blocks in this runtime (active by default; pass all=true to include bounded closed tombstones)",
        capabilities: ["v3", "agent", "wait"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        mcp: true,
        params: json!({
            "type": "object",
            "properties": {
                "all": { "type": "boolean", "description": "include retained closed-block tombstones (default false)" }
            },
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
        mcp: true,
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
    "plugin.host_blocks" => {
        summary: "List cross-client reconstructible Host Blocks emitted by host.luau plugins",
        capabilities: ["v3", "plugin"],
        permissions: [PermissionScope::ReadStatus],
        idempotency: Idempotency::ReadOnly,
        mcp: true,
        params: json!({
            "type": "object",
            "properties": {},
            "additionalProperties": false
        }),
        result: json!({
            "type": "array",
            "items": {
                "type": "object",
                "required": ["plugin_id", "kind", "title", "payload"]
            }
        }),
    },
    "patch.apply" => {
        summary: "Validate Baseline Fingerprints and normalized patch_sha256 under the file write lock and apply a zero-fuzz Patch Approval Card atomically",
        capabilities: ["v4", "patch"],
        permissions: [PermissionScope::MutateWorkspace],
        idempotency: Idempotency::OpId,
        // ADR-0016: withheld from `lyrel mcp` so a layout-authorized MCP agent can
        // never bypass ADR-0012 Patch Approval Cards. Kept in METHODS for the
        // desktop approval-card flow and `lyrel api`.
        mcp: false,
        params: json!({
            "type": "object",
            "required": ["op_id", "surface_id", "node_id", "patch_sha256", "files"],
            "properties": {
                "op_id": { "type": "string", "format": "uuid" },
                "surface_id": { "type": "string" },
                "node_id": { "type": "string" },
                "origin": {
                    "type": "object",
                    "required": ["origin"],
                    "properties": {
                        "origin": { "type": "string", "enum": ["tsp_surface", "diff_block"] }
                    }
                },
                "terminal": {
                    "type": ["object", "null"],
                    "required": ["id", "generation"],
                    "properties": {
                        "id": { "type": "string", "format": "uuid" },
                        "generation": { "type": "string", "format": "uuid" }
                    }
                },
                "target_host_id": { "type": ["string", "null"] },
                "workspace_root": { "type": ["string", "null"] },
                "patch_sha256": { "type": "string" },
                "files": { "type": "array", "items": { "type": "object" } },
                "confirmed_sensitive": { "type": "boolean" }
            }
        }),
        result: json!({
            "type": "object",
            "required": ["status", "op_id", "surface_id", "node_id", "patch_sha256", "message"]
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

/// Look up the declared permission scopes for a canonical RPC method from [`METHODS`].
pub fn required_scopes(name: &str) -> Option<&'static [PermissionScope]> {
    METHODS
        .iter()
        .find(|entry| entry.name == name)
        .map(|entry| entry.permissions)
}

/// Derive the required permission scopes for a JSON-RPC / MCP method call from [`METHODS`].
///
/// For `agent.send`, `mode.mode == "inject_pty"` requires [`PermissionScope::InjectPty`]
/// instead of [`PermissionScope::DeliverInbox`].
pub fn required_scopes_for_call(
    name: &str,
    params: Option<&Value>,
) -> Option<Vec<PermissionScope>> {
    let base = required_scopes(name)?;
    if name == "agent.send"
        && params
            .and_then(|p| p.get("mode"))
            .and_then(|m| m.get("mode"))
            .and_then(Value::as_str)
            == Some("inject_pty")
    {
        return Some(vec![PermissionScope::InjectPty]);
    }
    Some(base.to_vec())
}

/// Map a v2/v3 wire [`crate::push::Command`] to its canonical method name in [`METHODS`]
/// (when the command is governed by a permission scope) and derive the required
/// [`PermissionScope`] directly from [`METHODS`].
pub fn required_scope_for_command(command: &crate::push::Command) -> Option<PermissionScope> {
    use crate::agent::{AgentRequest, SendMode};
    use crate::push::Command;
    use crate::terminal::ClientRequest;
    use crate::workspace::{WorkspaceOp, WorkspaceRequest};

    let method_name: &str = match command {
        Command::RestrictScopes { .. }
        | Command::Pong(_)
        | Command::ImageCredit { .. }
        | Command::BulkCredit { .. }
        | Command::Unmap(_)
        | Command::Hello { .. }
        | Command::UnsubscribeWorkspace { .. } => return None,
        Command::SubscribeWorkspace { .. } => "workspace.snapshot",
        Command::ApiList => "api.list",
        Command::ApiDescribe { .. } => "api.describe",
        Command::ListHostBlocks => "plugin.host_blocks",
        Command::Attach { .. }
        | Command::History(_)
        | Command::ReadImage(_)
        | Command::OfferMapping { .. }
        | Command::AcceptMapping(_)
        | Command::ReadSurfaceSnapshot { .. }
        | Command::ReadBlob { .. } => "terminal.list",
        Command::StartSave { .. } | Command::FinishSave(_) => "terminal.open",
        Command::ApplyPatch(_) => "patch.apply",
        Command::Workspace(req) => match req {
            WorkspaceRequest::List => "workspace.list",
            WorkspaceRequest::Snapshot { .. } => "workspace.snapshot",
            WorkspaceRequest::GetReceipt { .. } => "workspace.receipt",
            WorkspaceRequest::Mutate { mutation, .. } => match &mutation.operation {
                WorkspaceOp::SplitBlock { .. } => "workspace.split_block",
                WorkspaceOp::MoveBlock { .. } => "workspace.move_block",
                WorkspaceOp::CloseBlockLeaf { .. } => "workspace.close_block_leaf",
                WorkspaceOp::UpdateBlock { .. } => "workspace.update_block",
                WorkspaceOp::ResizeSplit { .. } => "workspace.resize_split",
            },
        },
        Command::Agent(req) => match req {
            AgentRequest::InboxRead { .. } => "inbox.read",
            AgentRequest::Wait { .. } => "agent.wait",
            AgentRequest::ListAgents { .. } => "agent.list",
            AgentRequest::ResumeStatus { .. } => "agent.resume_status",
            AgentRequest::ReadEditableDraft { .. } => "inbox.read",
            AgentRequest::InboxDeliver { .. } => "inbox.deliver",
            AgentRequest::InboxAck { .. } => "inbox.ack",
            AgentRequest::ReportHook { .. } => "agent.hook",
            AgentRequest::Send { mode, .. } => {
                return match mode {
                    SendMode::Inbox { .. } | SendMode::Draft { .. } => {
                        required_scopes("agent.send").and_then(|s| s.first().copied())
                    }
                    SendMode::InjectPty { .. } => required_scopes("agent.pty_confirm.respond")
                        .and_then(|s| s.first().copied()),
                };
            }
            AgentRequest::GrantPtyToken { .. } => "agent.pty_token.grant",
            AgentRequest::RevokePtyToken { .. } => "agent.pty_token.revoke",
            AgentRequest::RequestPtyConfirm { .. } | AgentRequest::RespondPtyConfirm { .. } => {
                "agent.pty_confirm.respond"
            }
            AgentRequest::RegisterEditableDraft { .. } => "terminal.open",
        },
        Command::Request(req) => match req {
            ClientRequest::List
            | ClientRequest::DrainingTerminals
            | ClientRequest::Attach { .. }
            | ClientRequest::Update { .. }
            | ClientRequest::History { .. }
            | ClientRequest::ReadResource { .. } => "terminal.list",
            ClientRequest::Input(_)
            | ClientRequest::PointerInput { .. }
            | ClientRequest::Interrupt
            | ClientRequest::TakeControl => "agent.pty_confirm.respond",
            ClientRequest::Open(_)
            | ClientRequest::OpenWithDiskHistory(_)
            | ClientRequest::OpenSsh { .. }
            | ClientRequest::Resize(_)
            | ClientRequest::Close
            | ClientRequest::Hibernate(_)
            | ClientRequest::Wake { .. }
            | ClientRequest::DisconnectDraining { .. }
            | ClientRequest::Handover
            | ClientRequest::HandoverWithExceptions { .. }
            | ClientRequest::CancelHandover
            | ClientRequest::Shutdown
            | ClientRequest::File(_) => "terminal.open",
        },
        Command::Host(req) => return Some(req.required_scope()),
        Command::SubscribeAppEvents | Command::UnsubscribeAppEvents | Command::RuntimeStatus => {
            "api.list"
        }
        Command::GuiOpen { .. } | Command::BrowserOpen { .. } | Command::Preview { .. } => {
            "terminal.open"
        }
    };
    required_scopes(method_name).and_then(|scopes| scopes.first().copied())
}

pub fn default_capabilities() -> Vec<String> {
    vec![
        "v4".into(),
        "hello".into(),
        "workspace-events".into(),
        "app-callbacks".into(),
        "geometry-rev-pointer".into(),
        "host-rpc".into(),
        "surface-v3".into(),
        "api".into(),
        "terminal".into(),
        "workspace".into(),
        "agent".into(),
        "inbox".into(),
        "wait".into(),
        "pty-auth".into(),
        "resume".into(),
        "plugin".into(),
        "patch".into(),
    ]
}

/// Canonical OpenRPC 1.3.2 specification builder derived directly from [`METHODS`].
pub fn openrpc_document(protocol_version: u16, capabilities: &[String]) -> Value {
    let methods: Vec<Value> = list()
        .into_iter()
        .map(|method| {
            json!({
                "name": method.name,
                "summary": method.summary,
                "paramStructure": "by-name",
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
            "title": "Lyrel Runtime API",
            "version": format!("v{protocol_version}"),
            "description": "Auto-generated read-only OpenRPC specification derived from lyrel-wire::methods::METHODS.",
        },
        "x-protocol-version": protocol_version,
        "x-capabilities": capabilities,
        "methods": methods,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentRequest, SendMode};
    use crate::push::Command;
    use crate::workspace::WorkspaceRequest;

    #[test]
    fn methods_table_exposes_unique_names_permissions_and_op_id_metadata() {
        let all = list();
        assert!(all.len() >= 8);
        let mut names = std::collections::HashSet::new();
        for method in &all {
            assert!(
                names.insert(method.name.clone()),
                "duplicate method {}",
                method.name
            );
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

    #[test]
    fn single_permission_source_derives_scopes_for_calls_and_commands() {
        assert_eq!(
            required_scopes("workspace.split_block"),
            Some(&[PermissionScope::MutateWorkspace][..])
        );
        assert_eq!(required_scopes("unknown.method"), None);

        assert_eq!(
            required_scopes_for_call("agent.send", Some(&json!({ "mode": { "mode": "inbox" } }))),
            Some(vec![PermissionScope::DeliverInbox])
        );
        assert_eq!(
            required_scopes_for_call(
                "agent.send",
                Some(&json!({ "mode": { "mode": "inject_pty" } }))
            ),
            Some(vec![PermissionScope::InjectPty])
        );

        assert_eq!(
            required_scope_for_command(&Command::Workspace(WorkspaceRequest::List)),
            Some(PermissionScope::ReadStatus)
        );
        assert_eq!(
            required_scope_for_command(&Command::Agent(AgentRequest::Send {
                target_block: uuid::Uuid::nil(),
                text: "echo hi".into(),
                mode: SendMode::InjectPty {
                    submit: false,
                    token: None,
                    confirm_id: None,
                    draft_wait_ms: None,
                    draft_wait_timeout_ms: None,
                    allow_alt_screen: false,
                },
            })),
            Some(PermissionScope::InjectPty)
        );
        assert_eq!(
            required_scope_for_command(&Command::Pong(uuid::Uuid::nil())),
            None
        );
    }

    #[test]
    fn mcp_exposure_is_explicit_and_only_patch_apply_is_withheld() {
        assert_eq!(
            METHODS.len(),
            25,
            "METHODS table grew; update this contract"
        );
        let exposed: Vec<&str> = METHODS
            .iter()
            .filter(|entry| entry.mcp_exposed)
            .map(|entry| entry.name)
            .collect();
        assert_eq!(exposed.len(), 24);
        assert!(
            !METHODS
                .iter()
                .find(|e| e.name == "patch.apply")
                .unwrap()
                .mcp_exposed
        );
        for entry in METHODS {
            if entry.name == "patch.apply" {
                continue;
            }
            assert!(entry.mcp_exposed, "{} must stay MCP-exposed", entry.name);
        }
        // `patch.apply` stays in METHODS for desktop Patch Approval Cards and `lyrel api`.
        assert!(describe("patch.apply").is_some());
        assert_eq!(
            required_scopes("patch.apply"),
            Some(&[PermissionScope::MutateWorkspace][..])
        );
    }

    #[test]
    fn patch_apply_params_schema_matches_the_wire_dto() {
        let desc = describe("patch.apply").expect("patch.apply");
        let params = &desc.params_schema;
        // `PatchApplyRequest.terminal` is an optional `Terminal { id, generation }`
        // object — never a bare UUID string.
        let terminal = &params["properties"]["terminal"];
        assert_eq!(terminal["type"], json!(["object", "null"]));
        assert_eq!(terminal["required"], json!(["id", "generation"]));
        assert!(params["properties"].get("origin").is_some());
        for required in ["op_id", "surface_id", "node_id", "patch_sha256", "files"] {
            assert!(
                params["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v == required),
                "patch.apply params must require '{required}'"
            );
        }
    }

    #[test]
    fn terminal_open_params_schema_declares_disk_history() {
        let desc = describe("terminal.open").expect("terminal.open");
        let params = &desc.params_schema;
        assert_eq!(
            params["properties"]["disk_history"]["type"],
            json!(["boolean", "null"])
        );
        assert_eq!(
            params["properties"]["cwd"]["type"],
            json!(["string", "null"])
        );
    }

    #[test]
    fn runtime_api_openrpc_uses_canonical_methods_openrpc_builder() {
        let from_methods = openrpc_document(crate::push::VERSION, &default_capabilities());
        let from_runtime_api = crate::runtime_api::methods_openrpc_json();
        assert_eq!(from_methods, from_runtime_api);
    }
}
