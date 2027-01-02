//! Centralized `AuthorizationService` evaluating parsed domain operations against 9 additive semantic permissions.
//!
//! UI presets (`owner` / `operator` / `viewer`) expand solely into explicit [`DaemonPermission`]
//! grants and are never evaluated directly. Authorization never branches on raw RPC string names;
//! callers pass strongly-typed [`InboundOperation`] / [`OutboundOperation`] enums derived via
//! exhaustive matching over parsed `lyrel-protocol` messages.

mod inbound_ops;
mod outbound_ops;
mod policy;

pub use inbound_ops::InboundOperation;
pub use outbound_ops::{LegacyStatusKind, OutboundOperation};
pub use policy::AuthorizationService;

use std::collections::HashSet;

use lyrel_protocol::envelope::DaemonPermission;
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// All 9 additive semantic permissions in canonical order.
pub const ALL_DAEMON_PERMISSIONS: [DaemonPermission; 9] = [
    DaemonPermission::DaemonRead,
    DaemonPermission::DaemonManage,
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
    DaemonPermission::WorkspaceRead,
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::WorkspaceManage,
    DaemonPermission::AutomationManage,
    DaemonPermission::HubExecute,
];

/// Every client permission except [`DaemonPermission::HubExecute`].
pub const NON_HUB_CLIENT_PERMISSIONS: [DaemonPermission; 8] = [
    DaemonPermission::DaemonRead,
    DaemonPermission::DaemonManage,
    DaemonPermission::TunnelManage,
    DaemonPermission::AccessManage,
    DaemonPermission::WorkspaceRead,
    DaemonPermission::WorkspaceWrite,
    DaemonPermission::WorkspaceManage,
    DaemonPermission::AutomationManage,
];

/// UI-facing permission presets that expand strictly into explicit additive grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionPreset {
    /// Full administrative and Hub access (all 9 permissions).
    Owner,
    /// Operational workspace and automation access without daemon/access/tunnel/hub admin.
    Operator,
    /// Read-only daemon and workspace access.
    Viewer,
}

impl PermissionPreset {
    /// Expands this preset into explicit additive [`DaemonPermission`] grants.
    pub fn expand(self) -> Vec<DaemonPermission> {
        match self {
            Self::Owner => ALL_DAEMON_PERMISSIONS.to_vec(),
            Self::Operator => vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
                DaemonPermission::WorkspaceWrite,
                DaemonPermission::WorkspaceManage,
                DaemonPermission::AutomationManage,
            ],
            Self::Viewer => vec![
                DaemonPermission::DaemonRead,
                DaemonPermission::WorkspaceRead,
            ],
        }
    }
}

/// Resource scope reserved internally on [`Grant`] for fine-grained future authorization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GrantScope {
    /// Applies across the entire daemon.
    Global,
    /// Applies only to resources belonging to the specified project ID.
    Project(String),
    /// Applies only to resources belonging to the specified workspace ID.
    Workspace(String),
}

/// Internal resource-scoped permission grant.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Grant {
    /// Semantic permission granted.
    pub permission: DaemonPermission,
    /// Resource scope restricting where this grant applies.
    pub scope: GrantScope,
}

impl Grant {
    /// Creates a daemon-wide global grant for `permission`.
    pub const fn global(permission: DaemonPermission) -> Self {
        Self {
            permission,
            scope: GrantScope::Global,
        }
    }

    /// Returns whether this grant covers `target`.
    pub fn matches_target(&self, target: &ResourceTarget<'_>) -> bool {
        match (&self.scope, target) {
            (GrantScope::Global, _) => true,
            (_, ResourceTarget::Global) => true,
            (GrantScope::Project(allowed), ResourceTarget::Project { project_id }) => {
                allowed == project_id
            }
            (
                GrantScope::Project(allowed),
                ResourceTarget::Workspace {
                    project_id: Some(pid),
                    ..
                },
            ) => allowed == pid,
            (
                GrantScope::Project(_),
                ResourceTarget::Workspace {
                    project_id: None, ..
                },
            ) => false,
            (GrantScope::Workspace(_), ResourceTarget::Project { .. }) => false,
            (GrantScope::Workspace(allowed), ResourceTarget::Workspace { workspace_id, .. }) => {
                allowed == workspace_id
            }
        }
    }
}

/// Target resource evaluated against a session's [`Grant`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceTarget<'a> {
    /// Daemon-wide operation with no specific project/workspace target.
    Global,
    /// Operation targeting a specific project.
    Project {
        /// Stable project identifier (`prj_...`).
        project_id: &'a str,
    },
    /// Operation targeting a specific workspace (optionally under a project).
    Workspace {
        /// Stable workspace identifier.
        workspace_id: &'a str,
        /// Owning project identifier, if attached to a project.
        project_id: Option<&'a str>,
    },
}

/// Boolean formula expressing the permissions required for an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionRequirement {
    /// No permission required (available to any authenticated/open session).
    None,
    /// Caller must hold this exact permission.
    One(DaemonPermission),
    /// Caller must hold at least one permission in the slice (OR semantics).
    Any(&'static [DaemonPermission]),
    /// Caller must hold every permission in the slice (AND semantics).
    All(&'static [DaemonPermission]),
}

/// Parsed permission-bearing state for a live session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAuthorization {
    grants: Vec<Grant>,
}

impl SessionAuthorization {
    /// Creates an authorization snapshot granting `permissions` globally.
    pub fn from_permissions(permissions: impl IntoIterator<Item = DaemonPermission>) -> Self {
        let mut seen = HashSet::new();
        let grants = permissions
            .into_iter()
            .filter(|perm| seen.insert(*perm))
            .map(Grant::global)
            .collect();
        Self { grants }
    }

    /// Creates an authorization snapshot from explicit resource-scoped [`Grant`]s.
    pub fn from_grants(grants: Vec<Grant>) -> Self {
        Self { grants }
    }

    /// Returns the deduplicated list of permissions present in this session (across all scopes).
    pub fn list_permissions(&self) -> Vec<DaemonPermission> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for g in &self.grants {
            if seen.insert(g.permission) {
                out.push(g.permission);
            }
        }
        out
    }

    /// Returns the underlying resource-scoped grants.
    pub fn grants(&self) -> &[Grant] {
        &self.grants
    }

    /// Returns whether this session holds `permission` globally or for `target`.
    pub fn allows_permission_for(
        &self,
        permission: DaemonPermission,
        target: &ResourceTarget<'_>,
    ) -> bool {
        self.grants
            .iter()
            .any(|g| g.permission == permission && g.matches_target(target))
    }

    /// Returns whether this session satisfies `req` for `target`.
    pub fn allows_requirement(
        &self,
        req: PermissionRequirement,
        target: &ResourceTarget<'_>,
    ) -> bool {
        match req {
            PermissionRequirement::None => true,
            PermissionRequirement::One(p) => self.allows_permission_for(p, target),
            PermissionRequirement::Any(list) => {
                list.iter().any(|p| self.allows_permission_for(*p, target))
            }
            PermissionRequirement::All(list) => {
                list.iter().all(|p| self.allows_permission_for(*p, target))
            }
        }
    }
}

/// Error returned when a session lacks permission for a domain operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("permission denied for operation {operation}")]
pub struct AuthorizationError {
    /// Stable error code (`"permission_denied"`).
    pub code: &'static str,
    /// Debug name of the denied domain operation.
    pub operation: String,
    /// Requirement that was not satisfied.
    pub requirement: PermissionRequirement,
}
