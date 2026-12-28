//! All 27 Lyrel plugin lifecycle hooks (`subject.operation.position`) and `launchWrap` types.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Execution timing class for a lifecycle hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginHookTiming {
    /// Awaited before the operation proceeds; may modify, attach `wrap`, or block.
    BlockingBefore,
    /// Awaited after the operation completes (`worktree.create.after`).
    BlockingAfter,
    /// Dispatched asynchronously without blocking the daemon operation.
    FireAndForget,
}

/// Complete closed set of all 27 `subject.operation.position` plugin lifecycle hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PluginHookName {
    // 12 blocking `before` hooks
    /// `workspace.create.before`
    #[serde(rename = "workspace.create.before")]
    WorkspaceCreateBefore,
    /// `workspace.archive.before`
    #[serde(rename = "workspace.archive.before")]
    WorkspaceArchiveBefore,
    /// `worktree.create.before`
    #[serde(rename = "worktree.create.before")]
    WorktreeCreateBefore,
    /// `agent.create.before`
    #[serde(rename = "agent.create.before")]
    AgentCreateBefore,
    /// `agent.open.before`
    #[serde(rename = "agent.open.before")]
    AgentOpenBefore,
    /// `agent.permission.before`
    #[serde(rename = "agent.permission.before")]
    AgentPermissionBefore,
    /// `agent.message.before`
    #[serde(rename = "agent.message.before")]
    AgentMessageBefore,
    /// `terminal.create.before`
    #[serde(rename = "terminal.create.before")]
    TerminalCreateBefore,
    /// `command.run.before`
    #[serde(rename = "command.run.before")]
    CommandRunBefore,
    /// `access.admit.before`
    #[serde(rename = "access.admit.before")]
    AccessAdmitBefore,
    /// `access.policy.before`
    #[serde(rename = "access.policy.before")]
    AccessPolicyBefore,
    /// `access.invitation.before`
    #[serde(rename = "access.invitation.before")]
    AccessInvitationBefore,

    // 1 blocking `after` hook
    /// `worktree.create.after`
    #[serde(rename = "worktree.create.after")]
    WorktreeCreateAfter,

    // 14 non-blocking event hooks
    /// `workspace.create.after`
    #[serde(rename = "workspace.create.after")]
    WorkspaceCreateAfter,
    /// `workspace.archive.after`
    #[serde(rename = "workspace.archive.after")]
    WorkspaceArchiveAfter,
    /// `agent.create.after`
    #[serde(rename = "agent.create.after")]
    AgentCreateAfter,
    /// `agent.close.after`
    #[serde(rename = "agent.close.after")]
    AgentCloseAfter,
    /// `agent.archive.after`
    #[serde(rename = "agent.archive.after")]
    AgentArchiveAfter,
    /// `agent.turn.before`
    #[serde(rename = "agent.turn.before")]
    AgentTurnBefore,
    /// `agent.turn.after`
    #[serde(rename = "agent.turn.after")]
    AgentTurnAfter,
    /// `agent.permission.after`
    #[serde(rename = "agent.permission.after")]
    AgentPermissionAfter,
    /// `access.admit.after`
    #[serde(rename = "access.admit.after")]
    AccessAdmitAfter,
    /// `access.session.close.after`
    #[serde(rename = "access.session.close.after")]
    AccessSessionCloseAfter,
    /// `access.account.change.after`
    #[serde(rename = "access.account.change.after")]
    AccessAccountChangeAfter,
    /// `access.invitation.change.after`
    #[serde(rename = "access.invitation.change.after")]
    AccessInvitationChangeAfter,
    /// `access.policy.change.after`
    #[serde(rename = "access.policy.change.after")]
    AccessPolicyChangeAfter,
    /// `access.denied.after`
    #[serde(rename = "access.denied.after")]
    AccessDeniedAfter,
}

impl PluginHookName {
    /// All 27 lifecycle hooks in canonical order.
    pub const ALL: [Self; 27] = [
        // 12 blocking before
        Self::WorkspaceCreateBefore,
        Self::WorkspaceArchiveBefore,
        Self::WorktreeCreateBefore,
        Self::AgentCreateBefore,
        Self::AgentOpenBefore,
        Self::AgentPermissionBefore,
        Self::AgentMessageBefore,
        Self::TerminalCreateBefore,
        Self::CommandRunBefore,
        Self::AccessAdmitBefore,
        Self::AccessPolicyBefore,
        Self::AccessInvitationBefore,
        // 1 blocking after
        Self::WorktreeCreateAfter,
        // 14 fire-and-forget
        Self::WorkspaceCreateAfter,
        Self::WorkspaceArchiveAfter,
        Self::AgentCreateAfter,
        Self::AgentCloseAfter,
        Self::AgentArchiveAfter,
        Self::AgentTurnBefore,
        Self::AgentTurnAfter,
        Self::AgentPermissionAfter,
        Self::AccessAdmitAfter,
        Self::AccessSessionCloseAfter,
        Self::AccessAccountChangeAfter,
        Self::AccessInvitationChangeAfter,
        Self::AccessPolicyChangeAfter,
        Self::AccessDeniedAfter,
    ];

    /// Returns the exact dotted `subject.operation.position` hook name.
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::WorkspaceCreateBefore => "workspace.create.before",
            Self::WorkspaceArchiveBefore => "workspace.archive.before",
            Self::WorktreeCreateBefore => "worktree.create.before",
            Self::AgentCreateBefore => "agent.create.before",
            Self::AgentOpenBefore => "agent.open.before",
            Self::AgentPermissionBefore => "agent.permission.before",
            Self::AgentMessageBefore => "agent.message.before",
            Self::TerminalCreateBefore => "terminal.create.before",
            Self::CommandRunBefore => "command.run.before",
            Self::AccessAdmitBefore => "access.admit.before",
            Self::AccessPolicyBefore => "access.policy.before",
            Self::AccessInvitationBefore => "access.invitation.before",
            Self::WorktreeCreateAfter => "worktree.create.after",
            Self::WorkspaceCreateAfter => "workspace.create.after",
            Self::WorkspaceArchiveAfter => "workspace.archive.after",
            Self::AgentCreateAfter => "agent.create.after",
            Self::AgentCloseAfter => "agent.close.after",
            Self::AgentArchiveAfter => "agent.archive.after",
            Self::AgentTurnBefore => "agent.turn.before",
            Self::AgentTurnAfter => "agent.turn.after",
            Self::AgentPermissionAfter => "agent.permission.after",
            Self::AccessAdmitAfter => "access.admit.after",
            Self::AccessSessionCloseAfter => "access.session.close.after",
            Self::AccessAccountChangeAfter => "access.account.change.after",
            Self::AccessInvitationChangeAfter => "access.invitation.change.after",
            Self::AccessPolicyChangeAfter => "access.policy.change.after",
            Self::AccessDeniedAfter => "access.denied.after",
        }
    }

    /// Returns the timing contract for this hook.
    pub const fn timing(self) -> PluginHookTiming {
        match self {
            Self::WorkspaceCreateBefore
            | Self::WorkspaceArchiveBefore
            | Self::WorktreeCreateBefore
            | Self::AgentCreateBefore
            | Self::AgentOpenBefore
            | Self::AgentPermissionBefore
            | Self::AgentMessageBefore
            | Self::TerminalCreateBefore
            | Self::CommandRunBefore
            | Self::AccessAdmitBefore
            | Self::AccessPolicyBefore
            | Self::AccessInvitationBefore => PluginHookTiming::BlockingBefore,
            Self::WorktreeCreateAfter => PluginHookTiming::BlockingAfter,
            Self::WorkspaceCreateAfter
            | Self::WorkspaceArchiveAfter
            | Self::AgentCreateAfter
            | Self::AgentCloseAfter
            | Self::AgentArchiveAfter
            | Self::AgentTurnBefore
            | Self::AgentTurnAfter
            | Self::AgentPermissionAfter
            | Self::AccessAdmitAfter
            | Self::AccessSessionCloseAfter
            | Self::AccessAccountChangeAfter
            | Self::AccessInvitationChangeAfter
            | Self::AccessPolicyChangeAfter
            | Self::AccessDeniedAfter => PluginHookTiming::FireAndForget,
        }
    }

    /// Returns `true` for the three hooks permitted to propose a single-valued `launchWrap`.
    pub const fn supports_launch_wrap(self) -> bool {
        matches!(
            self,
            Self::AgentOpenBefore | Self::TerminalCreateBefore | Self::CommandRunBefore
        )
    }
}

/// Pure argv launcher wrapper returned by `agent.open.before`, `terminal.create.before`,
/// or `command.run.before`.
///
/// Within one launch cycle, at most one distinct non-empty wrap prefix is allowed;
/// conflicting wraps fail closed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchWrap {
    /// Absolute path to the wrapper executable.
    pub program: String,
    /// Pure argument list passed to the wrapper executable (`shell: false`).
    #[serde(default)]
    pub args: Vec<String>,
}

/// Outcome returned from a plugin lifecycle hook handler.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum HookDecision {
    /// Allow the operation to proceed unchanged.
    #[default]
    Continue,
    /// Reject/abort the operation with a stable error code and message.
    Block {
        /// Stable machine-readable rejection code.
        code: String,
        /// Human-readable rejection reason.
        message: String,
    },
    /// Allow the operation with structured contributions, warnings, or a `launchWrap`.
    Modify {
        /// Optional hook-specific patch payload (e.g. `env`, `tools`, `mcpServers`, `appendSystemPrompt`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        patch: Option<Value>,
        /// Optional non-fatal warnings (e.g. `workspace.archive.before`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
        /// Optional single-valued `launchWrap` prefix (only valid on launch-wrap hooks).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        wrap: Option<LaunchWrap>,
    },
}
