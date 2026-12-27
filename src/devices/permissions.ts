/**
 * Canonical 9 additive semantic permissions, UI preset expansions, expiration
 * options, anti-downgrade / pin rejection classification, and pure binary helpers
 * for **Devices**, **Relay**, and **Pairing invitation** governance.
 *
 * Security invariants:
 * - Presets (`owner` / `operator` / `viewer`) expand immediately into explicit
 *   additive permission arrays; role names are NEVER persisted or transmitted.
 * - Error scrubbing redacts invite tokens, host passwords, and tunnel tickets
 *   before displaying any error message in the UI.
 */

import { parseClientError, redactSecretsInMessage } from "../runtime/errors";

export { redactSecretsInMessage };

/** Canonical 9 additive semantic permissions matching `lyrel-protocol::DaemonPermission`. */
export const ALL_DAEMON_PERMISSIONS = [
  "daemon.read",
  "daemon.manage",
  "tunnel.manage",
  "access.manage",
  "workspace.read",
  "workspace.write",
  "workspace.manage",
  "automation.manage",
  "hub.execute",
] as const;

export type DaemonPermission = (typeof ALL_DAEMON_PERMISSIONS)[number];

/** UI-only convenience preset names; never persisted or sent on the wire. */
export type PermissionPresetId = "owner" | "operator" | "viewer";

/** Exact expansion matching `lyrel-daemon::authorization::PermissionPreset::expand`. */
export const PERMISSION_PRESETS: Record<PermissionPresetId, readonly DaemonPermission[]> = {
  owner: [...ALL_DAEMON_PERMISSIONS],
  operator: [
    "daemon.read",
    "workspace.read",
    "workspace.write",
    "workspace.manage",
    "automation.manage",
  ],
  viewer: ["daemon.read", "workspace.read"],
};

const PERMISSION_SET: ReadonlySet<string> = new Set(ALL_DAEMON_PERMISSIONS);

/** Translation key suffix under `devices.permissions.*` for each canonical permission. */
export const PERMISSION_I18N_KEYS: Record<
  DaemonPermission,
  | "devices.permissions.daemonRead"
  | "devices.permissions.daemonManage"
  | "devices.permissions.tunnelManage"
  | "devices.permissions.accessManage"
  | "devices.permissions.workspaceRead"
  | "devices.permissions.workspaceWrite"
  | "devices.permissions.workspaceManage"
  | "devices.permissions.automationManage"
  | "devices.permissions.hubExecute"
> = {
  "daemon.read": "devices.permissions.daemonRead",
  "daemon.manage": "devices.permissions.daemonManage",
  "tunnel.manage": "devices.permissions.tunnelManage",
  "access.manage": "devices.permissions.accessManage",
  "workspace.read": "devices.permissions.workspaceRead",
  "workspace.write": "devices.permissions.workspaceWrite",
  "workspace.manage": "devices.permissions.workspaceManage",
  "automation.manage": "devices.permissions.automationManage",
  "hub.execute": "devices.permissions.hubExecute",
};

/** Expiration duration presets for **Pairing invitation** creation (`expiresInMs`). */
export const INVITATION_EXPIRATION_OPTIONS: ReadonlyArray<{
  value: string;
  ms: number;
  labelKey:
    | "devices.invitations.exp15m"
    | "devices.invitations.exp1h"
    | "devices.invitations.exp24h"
    | "devices.invitations.exp7d"
    | "devices.invitations.exp30d";
}> = [
  { value: String(15 * 60_000), ms: 15 * 60_000, labelKey: "devices.invitations.exp15m" },
  { value: String(60 * 60_000), ms: 60 * 60_000, labelKey: "devices.invitations.exp1h" },
  { value: String(24 * 60 * 60_000), ms: 24 * 60 * 60_000, labelKey: "devices.invitations.exp24h" },
  { value: String(7 * 24 * 60 * 60_000), ms: 7 * 24 * 60 * 60_000, labelKey: "devices.invitations.exp7d" },
  { value: String(30 * 24 * 60 * 60_000), ms: 30 * 24 * 60 * 60_000, labelKey: "devices.invitations.exp30d" },
];

/** Expands a UI preset into a fresh mutable array of explicit additive permissions. */
export function expandPreset(preset: PermissionPresetId): DaemonPermission[] {
  return [...PERMISSION_PRESETS[preset]];
}

/** Filters to canonical 9 permissions, deduplicates, and sorts in canonical order. */
export function normalizePermissions(input: readonly string[]): DaemonPermission[] {
  const present = new Set<string>();
  for (const item of input) {
    const trimmed = item.trim();
    if (PERMISSION_SET.has(trimmed)) {
      present.add(trimmed);
    }
  }
  return ALL_DAEMON_PERMISSIONS.filter((perm) => present.has(perm));
}

/** Toggles one canonical permission inside an explicit additive grant list. */
export function togglePermission(
  current: readonly string[],
  permission: DaemonPermission,
  checked: boolean,
): DaemonPermission[] {
  const next = new Set(normalizePermissions(current));
  if (checked) {
    next.add(permission);
  } else {
    next.delete(permission);
  }
  return ALL_DAEMON_PERMISSIONS.filter((perm) => next.has(perm));
}

/** Parses a comma-separated string list into trimmed non-empty entries, or `null` when empty. */
export function parseCsvList(raw: string): string[] | null {
  const items = raw
    .split(",")
    .map((part) => part.trim())
    .filter((part) => part.length > 0);
  return items.length > 0 ? items : null;
}

/** Classified anti-downgrade or pinning rejection shown in a destructive security alert. */
export interface SecurityRejectionInfo {
  /** Recognized WebSocket close code (`1008`, `4002`, or `4003`), if present. */
  closeCode: 1008 | 4002 | 4003 | null;
  /** High-level rejection category for actionable i18n copy. */
  reasonKind: "downgrade" | "record" | "pin_mismatch" | "generic";
  /** Redacted detail string safe to render in the UI. */
  detail: string;
}

function extractCloseCode(raw: string, err: unknown): 1008 | 4002 | 4003 | null {
  // Check structured JSON payload first (`lyrel-native` emits `closeCode`).
  const sep = raw.indexOf(": {");
  if (sep > 0) {
    try {
      const parsed = JSON.parse(raw.slice(sep + 2)) as { closeCode?: unknown };
      if (parsed.closeCode === 1008 || parsed.closeCode === 4002 || parsed.closeCode === 4003) {
        return parsed.closeCode;
      }
    } catch {
      // Fall through to regex inspection.
    }
  }
  if (err && typeof err === "object" && "closeCode" in err) {
    const code = (err as { closeCode?: unknown }).closeCode;
    if (code === 1008 || code === 4002 || code === 4003) {
      return code;
    }
  }
  if (/\b4002\b/.test(raw)) return 4002;
  if (/\b4003\b/.test(raw)) return 4003;
  if (/\b1008\b/.test(raw)) return 1008;
  return null;
}

/**
 * Detects anti-downgrade and pinning rejections (`1008`, `4002`, `4003`,
 * `protected_security_required`, or public key pin mismatch). Returns `null`
 * for ordinary non-security errors.
 */
export function classifySecurityRejection(err: unknown): SecurityRejectionInfo | null {
  const raw =
    typeof err === "string"
      ? err
      : err && typeof err === "object" && "message" in err && typeof err.message === "string"
        ? err.message
        : String(err);

  const parsed = parseClientError(err);
  const closeCode = extractCloseCode(raw, err);
  const haystack = `${raw} ${parsed.code} ${parsed.daemonCode ?? ""} ${parsed.message}`.toLowerCase();

  const isPinMismatch =
    haystack.includes("pin mismatch") ||
    haystack.includes("pinned identity") ||
    haystack.includes("key mismatch") ||
    haystack.includes("identity mismatch") ||
    haystack.includes("identity_conflict") ||
    haystack.includes("identity changed");
  const isProtectedRequired =
    haystack.includes("protected_security_required") ||
    haystack.includes("security=protected") ||
    haystack.includes("legacy handshake") ||
    haystack.includes("legacy nacl") ||
    haystack.includes("downgrade");
  const isRecordFailure =
    closeCode === 4003 ||
    haystack.includes("record authentication") ||
    haystack.includes("protectedrecordfailed");

  if (closeCode === null && !isPinMismatch && !isProtectedRequired && !isRecordFailure) {
    return null;
  }

  let reasonKind: SecurityRejectionInfo["reasonKind"] = "generic";
  if (isPinMismatch) {
    reasonKind = "pin_mismatch";
  } else if (isRecordFailure) {
    reasonKind = "record";
  } else if (closeCode === 1008 || closeCode === 4002 || isProtectedRequired) {
    reasonKind = "downgrade";
  }

  return {
    closeCode,
    reasonKind,
    detail: redactSecretsInMessage(parsed.message || raw),
  };
}

const BASE64_CHARS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/** Encodes raw bytes to standard base64 without depending on DOM `btoa`. */
export function encodeBytesToBase64(bytes: Uint8Array): string {
  if (bytes.length === 0) return "";
  let out = "";
  const len = bytes.length;
  for (let i = 0; i < len; i += 3) {
    const b0 = bytes[i];
    const b1 = i + 1 < len ? bytes[i + 1] : 0;
    const b2 = i + 2 < len ? bytes[i + 2] : 0;
    const triplet = (b0 << 16) | (b1 << 8) | b2;
    out += BASE64_CHARS[(triplet >> 18) & 0x3f];
    out += BASE64_CHARS[(triplet >> 12) & 0x3f];
    out += i + 1 < len ? BASE64_CHARS[(triplet >> 6) & 0x3f] : "=";
    out += i + 2 < len ? BASE64_CHARS[triplet & 0x3f] : "=";
  }
  return out;
}
