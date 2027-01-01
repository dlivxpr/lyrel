/**
 * Pure, testable domain & presentation helpers for **Connected hosts**,
 * **Hub** relationship states (including exact `4403` split classification),
 * platform transport gating, and Triggers-as-Code summaries.
 */

import type { TranslationKey } from "nsh/i18n";
import { parseClientError, redactSecretsInMessage } from "../runtime/errors";

export type ConnectedHostTransportCandidate = "directWs" | "relay" | "sshTunnel";

export type ConnectedHostStatusKey =
  | "connected"
  | "connecting"
  | "offline"
  | "error"
  | "disabled";

export type ConnectedHostStatusTone =
  | "success"
  | "info"
  | "warning"
  | "destructive"
  | "muted";

export type CanonicalHubState =
  | "not_connected"
  | "connecting"
  | "connected"
  | "reconnecting"
  | "disconnecting"
  | "revoked";

export type HubBannerKind =
  | "none"
  | "permission_mismatch"
  | "revoked"
  | "transient_error";

export interface PlatformCapabilityLike {
  readonly desktop: boolean;
  readonly os: string;
}

export type ConnectionValidationResult =
  | { readonly ok: true; readonly normalized: string }
  | { readonly ok: false; readonly code: string; readonly reasonKey: string };

export interface RouteProvenance {
  readonly principal: string;
  readonly serverId: string;
  readonly producer: string;
}

export interface HubStatusLike {
  readonly state: string;
  readonly permissions: readonly string[];
  readonly lastError?: string | null;
}

export interface HubBannerClassification {
  readonly kind: HubBannerKind;
  readonly reason: string | null;
}

/** Exact WS `4403` close reason emitted by **Hub** for recoverable permission mismatch. */
export const HUB_PERMISSION_MISMATCH_WIRE_REASON =
  "daemon session permissions do not match enrollment";

/** Exact daemon remediation hint persisted on recoverable `4403` permission mismatch. */
export const HUB_PERMISSION_MISMATCH_HINT_FRAGMENT =
  "hub and daemon permissions differ";

/** Error codes signaling a pinned identity conflict or auth failure requiring operator review. */
const IDENTITY_CONFLICT_CODES = new Set([
  "server_id_mismatch",
  "duplicate_host",
  "self_host",
  "auth_failed",
  "identity_mismatch",
  "duplicate_identity",
]);

/**
 * Returns `true` only on native desktop OSes (`windows`, `macos`, `linux`).
 * Web and mobile platforms cannot spawn a managed local SSH tunnel subprocess.
 */
export function isSshTunnelSupportedOnPlatform(
  info: PlatformCapabilityLike,
): boolean {
  return info.desktop && info.os !== "web";
}

/**
 * Validates a **Connected host** connection target against transport kind and platform support.
 * Never embeds or echoes secrets.
 */
export function validateConnectedHostConnection(
  transport: ConnectedHostTransportCandidate,
  rawUrl: string,
  info: PlatformCapabilityLike,
): ConnectionValidationResult {
  if (transport === "sshTunnel" && !isSshTunnelSupportedOnPlatform(info)) {
    return {
      ok: false,
      code: "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM",
      reasonKey: "hosts.form.sshUnavailableBody",
    };
  }

  const trimmed = rawUrl.trim();
  if (!trimmed) {
    return {
      ok: false,
      code: "INVALID_ARGUMENT",
      reasonKey: "hosts.form.connectionRequired",
    };
  }

  const lower = trimmed.toLowerCase();

  if (transport === "directWs") {
    if (!lower.startsWith("ws://") && !lower.startsWith("wss://")) {
      return {
        ok: false,
        code: "INVALID_ARGUMENT",
        reasonKey: "hosts.form.invalidSchemeDirect",
      };
    }
    return { ok: true, normalized: trimmed };
  }

  if (transport === "relay") {
    if (!lower.startsWith("relay://")) {
      return {
        ok: false,
        code: "INVALID_ARGUMENT",
        reasonKey: "hosts.form.invalidSchemeRelay",
      };
    }
    const qIdx = trimmed.indexOf("?");
    if (qIdx >= 0) {
      const query = trimmed.slice(qIdx + 1).toLowerCase();
      for (const pair of query.split("&")) {
        const eq = pair.indexOf("=");
        if (eq > 0 && pair.slice(0, eq) === "security") {
          const val = pair.slice(eq + 1);
          if (val !== "protected") {
            return {
              ok: false,
              code: "RELAY_DOWNGRADE_FORBIDDEN",
              reasonKey: "hosts.form.downgradedRelay",
            };
          }
        }
      }
    }
    return { ok: true, normalized: trimmed };
  }

  // sshTunnel (desktop native verified above)
  if (!lower.startsWith("ssh://")) {
    return {
      ok: false,
      code: "INVALID_ARGUMENT",
      reasonKey: "hosts.form.invalidSchemeSsh",
    };
  }
  if (trimmed.includes("#")) {
    return {
      ok: false,
      code: "INVALID_ARGUMENT",
      reasonKey: "hosts.form.sshFragmentForbidden",
    };
  }
  const rest = trimmed.slice("ssh://".length);
  const queryIdx = rest.indexOf("?");
  const authority = queryIdx >= 0 ? rest.slice(0, queryIdx) : rest;
  const query = queryIdx >= 0 ? rest.slice(queryIdx + 1).toLowerCase() : "";
  const atIdx = authority.indexOf("@");
  if (atIdx >= 0 && authority.slice(0, atIdx).includes(":")) {
    return {
      ok: false,
      code: "INVALID_ARGUMENT",
      reasonKey: "hosts.form.sshPasswordForbidden",
    };
  }
  if (query.split("&").some((pair) => pair.startsWith("password="))) {
    return {
      ok: false,
      code: "INVALID_ARGUMENT",
      reasonKey: "hosts.form.sshPasswordForbidden",
    };
  }
  return { ok: true, normalized: trimmed };
}

/**
 * Returns `true` when a **Connected host** error represents a pinned identity
 * conflict or authentication failure awaiting explicit `replaceIdentity`.
 */
export function isIdentityConflictError(
  errorCode: string | null | undefined,
  errorMessage: string | null | undefined,
): boolean {
  if (errorCode) {
    const normalized = errorCode.trim().toLowerCase();
    if (IDENTITY_CONFLICT_CODES.has(normalized)) return true;
  }
  if (errorMessage) {
    const lower = errorMessage.toLowerCase();
    if (
      lower.includes("replaceidentity") ||
      lower.includes("identity changed") ||
      lower.includes("server_id_mismatch") ||
      lower.includes("identity_mismatch") ||
      lower.includes("duplicate_identity")
    ) {
      return true;
    }
  }
  return false;
}

/**
 * Maps wire **Connected host** status and `enabled` flag into canonical UI status key + semantic tone.
 */
export function classifyConnectedHostStatus(
  status: string,
  enabled: boolean,
): { readonly key: ConnectedHostStatusKey; readonly tone: ConnectedHostStatusTone } {
  const normalized = status.trim().toLowerCase();
  if (!enabled || normalized === "disabled") {
    return { key: "disabled", tone: "muted" };
  }
  if (normalized === "online" || normalized === "connected") {
    return { key: "connected", tone: "success" };
  }
  if (normalized === "connecting") {
    return { key: "connecting", tone: "info" };
  }
  if (normalized === "error") {
    return { key: "error", tone: "destructive" };
  }
  return { key: "offline", tone: "warning" };
}

/**
 * Formats an ISO-8601 `nextRetryAt` timestamp into a short relative backoff ETA.
 */
export function formatRetryBackoff(
  nextRetryAtIso: string | null | undefined,
  nowMs: number = Date.now(),
): string | null {
  if (!nextRetryAtIso) return null;
  const target = Date.parse(nextRetryAtIso);
  if (!Number.isFinite(target)) return null;
  const diffSec = Math.ceil((target - nowMs) / 1000);
  if (diffSec <= 0) return "now";
  if (diffSec < 60) return `${diffSec}s`;
  const mins = Math.floor(diffSec / 60);
  const secs = diffSec % 60;
  return secs > 0 ? `${mins}m ${secs}s` : `${mins}m`;
}

/**
 * Parses a percent-encoded **Connected host** provenance string:
 * `route:<principal>:<serverId>:<producer>`.
 */
export function extractRouteProvenance(
  sourceId: string | null | undefined,
): RouteProvenance | null {
  if (!sourceId || !sourceId.startsWith("route:")) return null;
  const parts = sourceId.split(":");
  if (parts.length < 4) return null;
  const safeDecode = (segment: string): string => {
    try {
      return decodeURIComponent(segment);
    } catch {
      return segment;
    }
  };
  return {
    principal: safeDecode(parts[1]),
    serverId: safeDecode(parts[2]),
    producer: safeDecode(parts.slice(3).join(":")),
  };
}

/**
 * Normalizes wire **Hub** relationship states into the canonical 6-state union.
 */
export function normalizeHubState(rawState: string): CanonicalHubState {
  switch (rawState.trim().toLowerCase()) {
    case "connecting":
    case "pending":
      return "connecting";
    case "connected":
    case "active":
      return "connected";
    case "reconnecting":
      return "reconnecting";
    case "disconnecting":
      return "disconnecting";
    case "revoked":
      return "revoked";
    case "not_connected":
    case "disconnected":
    default:
      return "not_connected";
  }
}

/** Maps a canonical **Hub** state to a semantic `StatusPill` tone. */
export function hubStateTone(state: CanonicalHubState): ConnectedHostStatusTone {
  switch (state) {
    case "connected":
      return "success";
    case "connecting":
      return "info";
    case "reconnecting":
      return "warning";
    case "revoked":
      return "destructive";
    case "disconnecting":
    case "not_connected":
    default:
      return "muted";
  }
}

/** Returns `true` when the explicit `"hub.execute"` permission grant is present. */
export function hasHubExecutePermission(permissions: readonly string[]): boolean {
  return permissions.includes("hub.execute");
}

/**
 * Exact `4403` split classifier for **Hub** relationship status:
 * - `permission_mismatch`: recoverable WS `4403` where local credentials are KEPT and retried.
 * - `revoked`: permanent revocation (`state === "revoked"`) where local credentials were cleared.
 * - `transient_error`: non-fatal disconnect or network error.
 * - `none`: healthy or idle state.
 */
export function classifyHubStatus(status: HubStatusLike): HubBannerClassification {
  const canonical = normalizeHubState(status.state);
  const reason = status.lastError?.trim() ? status.lastError.trim() : null;

  if (canonical === "revoked") {
    return { kind: "revoked", reason };
  }

  if (reason) {
    const lower = reason.toLowerCase();
    if (
      lower.includes(HUB_PERMISSION_MISMATCH_WIRE_REASON) ||
      lower.includes(HUB_PERMISSION_MISMATCH_HINT_FRAGMENT) ||
      lower.includes("align with enrollment")
    ) {
      return { kind: "permission_mismatch", reason };
    }
    return { kind: "transient_error", reason };
  }

  return { kind: "none", reason: null };
}

export interface ClientHostErrorClassification {
  readonly kind:
    | "password_required"
    | "incorrect_password"
    | "invite_required"
    | "invite_expired"
    | "invite_used"
    | "invalid_invite"
    | "device_revoked"
    | "access_revoked"
    | "device_not_verified"
    | "pin_mismatch"
    | "update_required"
    | "ssh_unavailable"
    | "timeout"
    | "refused"
    | "unreachable"
    | "unknown";
  readonly titleKey: TranslationKey;
  readonly descriptionKey?: TranslationKey;
  readonly needsPassword: boolean;
  readonly isPinConflict: boolean;
  readonly retryable: boolean;
  readonly detail: string;
}

/**
 * Classifies connection/handshake errors from `HostRuntime` or `Daemon` into
 * structured, secret-redacted UI refusal guidance (`hostRefusal.*` & `pairing.*`).
 */
export function classifyClientHostError(err: unknown): ClientHostErrorClassification {
  const parsed = parseClientError(err);
  const detail = redactSecretsInMessage(parsed.message || parsed.userDetail);
  const lower = detail.toLowerCase();

  if (lower.includes("incorrect_password") || lower.includes("wrong password")) {
    return {
      kind: "incorrect_password",
      titleKey: "hostRefusal.incorrectPassword.title",
      descriptionKey: "hostRefusal.incorrectPassword.description",
      needsPassword: true,
      isPinConflict: false,
      retryable: true,
      detail,
    };
  }
  if (lower.includes("password_required") || lower.includes("password required")) {
    return {
      kind: "password_required",
      titleKey: "hostRefusal.passwordRequired.title",
      descriptionKey: "hostRefusal.passwordRequired.description",
      needsPassword: true,
      isPinConflict: false,
      retryable: true,
      detail,
    };
  }
  if (
    lower.includes("daemon_pin_mismatch") ||
    lower.includes("pin_mismatch") ||
    lower.includes("public key did not match")
  ) {
    return {
      kind: "pin_mismatch",
      titleKey: "pairing.hostConfirmation.keyChanged.title",
      descriptionKey: "pairing.hostConfirmation.keyChanged.description",
      needsPassword: false,
      isPinConflict: true,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("device_revoked")) {
    return {
      kind: "device_revoked",
      titleKey: "hostRefusal.deviceRevoked.title",
      descriptionKey: "hostRefusal.deviceRevoked.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("access_revoked")) {
    return {
      kind: "access_revoked",
      titleKey: "hostRefusal.accessRevoked.title",
      descriptionKey: "hostRefusal.accessRevoked.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("device_not_verified")) {
    return {
      kind: "device_not_verified",
      titleKey: "hostRefusal.deviceNotVerified.title",
      descriptionKey: "hostRefusal.deviceNotVerified.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("invite_used")) {
    return {
      kind: "invite_used",
      titleKey: "hostRefusal.inviteUsed.title",
      descriptionKey: "hostRefusal.inviteUsed.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("invite_expired")) {
    return {
      kind: "invite_expired",
      titleKey: "hostRefusal.inviteExpired.title",
      descriptionKey: "hostRefusal.inviteExpired.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("invalid_invite")) {
    return {
      kind: "invalid_invite",
      titleKey: "hostRefusal.invalidInvite.title",
      descriptionKey: "hostRefusal.invalidInvite.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("pairing_required")) {
    return {
      kind: "invite_required",
      titleKey: "hostRefusal.pairingRequired.title",
      descriptionKey: "hostRefusal.pairingRequired.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("invite_required")) {
    return {
      kind: "invite_required",
      titleKey: "hostRefusal.inviteRequired.title",
      descriptionKey: "hostRefusal.inviteRequired.description",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("update_required") || lower.includes("unsupported_auth")) {
    return {
      kind: "update_required",
      titleKey: "hostRefusal.updateRequired.title",
      descriptionKey: "hostRefusal.updateRequired.incompatibleDescription",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (
    parsed.code === "ERR_FEATURE_UNAVAILABLE_ON_PLATFORM" ||
    lower.includes("ssh tunnel unavailable")
  ) {
    return {
      kind: "ssh_unavailable",
      titleKey: "hosts.form.sshUnavailableTitle",
      descriptionKey: "hosts.form.sshUnavailableBody",
      needsPassword: false,
      isPinConflict: false,
      retryable: false,
      detail,
    };
  }
  if (lower.includes("timed out") || lower.includes("timeout")) {
    return {
      kind: "timeout",
      titleKey: "pairing.direct.errors.failedTitle",
      descriptionKey: "pairing.direct.errors.timedOut",
      needsPassword: false,
      isPinConflict: false,
      retryable: true,
      detail,
    };
  }
  if (lower.includes("connection refused") || lower.includes("econnrefused")) {
    return {
      kind: "refused",
      titleKey: "pairing.direct.errors.failedTitle",
      descriptionKey: "pairing.direct.errors.refused",
      needsPassword: false,
      isPinConflict: false,
      retryable: true,
      detail,
    };
  }
  if (
    lower.includes("unreachable") ||
    lower.includes("dns") ||
    lower.includes("failed to connect") ||
    lower.includes("socket closed") ||
    lower.includes("connection lost")
  ) {
    return {
      kind: "unreachable",
      titleKey: "pairing.direct.errors.failedTitle",
      descriptionKey: "pairing.direct.errors.unableToConnect",
      needsPassword: false,
      isPinConflict: false,
      retryable: true,
      detail,
    };
  }
  return {
    kind: "unknown",
    titleKey: "pairing.direct.errors.failedTitle",
    needsPassword: false,
    isPinConflict: false,
    retryable: true,
    detail,
  };
}
