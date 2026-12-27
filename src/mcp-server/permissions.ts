/**
 * External MCP Server permission presets and exact set-equality matching,
 * aligned with `lyrel-protocol::session::mcp_server` and Paseo `v0.22.4`.
 *
 * Security invariant: presets (`read`, `orchestrate`, `full`) are UI-only
 * convenience shortcuts that always expand immediately into explicit additive
 * `DaemonPermission[]` arrays. Preset names are never sent on the wire or stored.
 */

import {
  ALL_DAEMON_PERMISSIONS,
  normalizePermissions,
  PERMISSION_I18N_KEYS,
  togglePermission,
  type DaemonPermission,
} from "../devices/permissions";

export {
  ALL_DAEMON_PERMISSIONS,
  normalizePermissions,
  PERMISSION_I18N_KEYS,
  togglePermission,
  type DaemonPermission,
};

/** Canonical external MCP permission preset identifiers. */
export type McpServerPermissionPreset = "read" | "orchestrate" | "full";

/** Display and matching order for external MCP permission presets. */
export const MCP_SERVER_PERMISSION_PRESET_ORDER: readonly McpServerPermissionPreset[] = [
  "read",
  "orchestrate",
  "full",
];

/** Exact Paseo `v0.22.4` additive permission expansion per external MCP preset. */
export const MCP_SERVER_PERMISSION_PRESETS: Record<
  McpServerPermissionPreset,
  readonly DaemonPermission[]
> = {
  read: ["daemon.read", "workspace.read"],
  orchestrate: ["daemon.read", "workspace.read", "workspace.write"],
  full: [
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
  ],
};

/** Expands an external MCP preset into a fresh mutable array of explicit permissions. */
export function expandMcpServerPreset(
  preset: McpServerPermissionPreset,
): DaemonPermission[] {
  return [...MCP_SERVER_PERMISSION_PRESETS[preset]];
}

/**
 * Matches an explicit permission list against [`MCP_SERVER_PERMISSION_PRESETS`]
 * by exact set equality (ignoring order and duplicates). Returns `null` when
 * the set does not exactly match any canonical preset.
 */
export function matchMcpServerPermissionPreset(
  permissions: readonly string[],
): McpServerPermissionPreset | null {
  const actual = new Set<string>();
  for (const item of permissions) {
    const trimmed = item.trim();
    if (trimmed.length > 0) actual.add(trimmed);
  }
  for (const preset of MCP_SERVER_PERMISSION_PRESET_ORDER) {
    const expected = MCP_SERVER_PERMISSION_PRESETS[preset];
    if (actual.size !== expected.length) continue;
    let allMatch = true;
    for (const perm of expected) {
      if (!actual.has(perm)) {
        allMatch = false;
        break;
      }
    }
    if (allMatch) return preset;
  }
  return null;
}
