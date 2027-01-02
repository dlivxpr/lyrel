/**
 * Cold-start notification deep-link guard.
 *
 * Every notification press ID is normalized to a candidate URL and validated
 * strictly through `evaluateExternalUrl` (`external-protocol-policy`).
 * If the **Directory** initial sync has not yet settled when a notification
 * press arrives, the target route is queued until Directory readiness settles,
 * then resolved against known Hosts/Workspaces/Agents/Terminals. Missing
 * targets produce a recoverable notice and fall back safely to Home.
 */
import { signal } from "nsh";
import {
  directoryInitialSyncSettled,
  findWorkspaceByIds,
  hostsMirror,
} from "../store/workspace_catalog_store";
import {
  evaluateExternalUrl,
  isValidOpaqueId,
  type AppRoute,
  type ExternalProtocolRejectReason,
} from "../router";

export type NotificationPressOutcome =
  | "queued"
  | "navigated"
  | "missing_target"
  | "rejected"
  | "pair_invite_queued";

export interface ColdStartDeepLinkGuardOptions {
  /** Returns `true` once initial Directory sync has settled. */
  isDirectoryReady?: () => boolean;
  /** Checks whether a resolved target route exists in the synced Directory. */
  targetExists?: (route: AppRoute) => boolean;
  /** Navigates to a validated target route (or Home fallback). */
  onNavigate?: (route: AppRoute) => void;
  /** Invoked when a queued target is missing after Directory sync settles. */
  onMissingTarget?: (route: AppRoute) => void;
  /** Invoked when a notification press payload fails `external-protocol-policy`. */
  onRejected?: (reason: ExternalProtocolRejectReason, raw: string) => void;
  /** Invoked when a notification press carries a valid pairing invitation link. */
  onPairInvite?: (rawUrl: string, inviteCode?: string) => void;
}

export interface ColdStartDeepLinkGuard {
  /** Validates and handles a notification press `id`. */
  handlePress(rawId: string): NotificationPressOutcome;
  /** Attempts to flush any queued route once Directory sync has settled. */
  flushIfReady(): NotificationPressOutcome | null;
  /** Reactive accessor for the currently queued cold-start route, if any. */
  pendingRoute(): AppRoute | null;
  /** Clears any queued cold-start route without navigating. */
  clearPending(): void;
}

/**
 * Converts compact notification IDs into canonical `lyrel://` URLs while
 * leaving full URLs untouched so `evaluateExternalUrl` validates every scheme.
 *
 * Supported compact forms:
 * - `agent:<hostId>:<agentId>[:<workspaceId>]`
 * - `terminal:<hostId>:<terminalId>[:<workspaceId>]`
 * - `workspace:<hostId>:<workspaceId>`
 */
export function notificationIdToUrl(rawId: string): string {
  const trimmed = rawId.trim();
  if (!trimmed) return "";
  if (trimmed.includes("://")) return trimmed;

  const parts = trimmed.split(":");
  const kind = parts[0];
  if (kind === "agent" && (parts.length === 3 || parts.length === 4)) {
    const [, hostId, agentId, workspaceId] = parts;
    if (
      isValidOpaqueId(hostId) &&
      isValidOpaqueId(agentId) &&
      (workspaceId === undefined || isValidOpaqueId(workspaceId))
    ) {
      const base = `lyrel://h/${encodeURIComponent(hostId)}/agent/${encodeURIComponent(agentId)}`;
      return workspaceId ? `${base}?workspace=${encodeURIComponent(workspaceId)}` : base;
    }
  }
  if (kind === "terminal" && (parts.length === 3 || parts.length === 4)) {
    const [, hostId, terminalId, workspaceId] = parts;
    if (
      isValidOpaqueId(hostId) &&
      isValidOpaqueId(terminalId) &&
      (workspaceId === undefined || isValidOpaqueId(workspaceId))
    ) {
      const base = `lyrel://h/${encodeURIComponent(hostId)}/terminal/${encodeURIComponent(terminalId)}`;
      return workspaceId ? `${base}?workspace=${encodeURIComponent(workspaceId)}` : base;
    }
  }
  if (kind === "workspace" && parts.length === 3) {
    const [, hostId, workspaceId] = parts;
    if (isValidOpaqueId(hostId) && isValidOpaqueId(workspaceId)) {
      return `lyrel://h/${encodeURIComponent(hostId)}/workspace/${encodeURIComponent(workspaceId)}`;
    }
  }

  return trimmed;
}

/** Default Directory target existence check using read-only TSX mirror state. */
export function defaultDirectoryTargetExists(route: AppRoute): boolean {
  switch (route.kind) {
    case "home":
    case "settings":
    case "schedules":
    case "gallery":
    case "plugin":
    case "plugins":
      return true;
    case "workspace":
      return Boolean(findWorkspaceByIds(route.hostId, route.workspaceId));
    case "agent": {
      const hostKnown = hostsMirror().some((h) => h.hostId === route.hostId);
      if (!hostKnown) return false;
      if (route.workspaceId) {
        return Boolean(findWorkspaceByIds(route.hostId, route.workspaceId));
      }
      return true;
    }
    case "terminal": {
      const hostKnown = hostsMirror().some((h) => h.hostId === route.hostId);
      if (!hostKnown) return false;
      if (route.workspaceId) {
        return Boolean(findWorkspaceByIds(route.hostId, route.workspaceId));
      }
      return true;
    }
  }
}

function requiresDirectoryReadiness(route: AppRoute): boolean {
  return route.kind === "agent" || route.kind === "terminal" || route.kind === "workspace";
}

/** Creates a cold-start deep-link guard backed by `external-protocol-policy`. */
export function createColdStartDeepLinkGuard(
  options: ColdStartDeepLinkGuardOptions = {},
): ColdStartDeepLinkGuard {
  const isDirectoryReady = options.isDirectoryReady ?? directoryInitialSyncSettled;
  const targetExists = options.targetExists ?? defaultDirectoryTargetExists;
  const pendingSignal = signal<AppRoute | null>(null);

  const resolveAndRoute = (route: AppRoute): NotificationPressOutcome => {
    if (requiresDirectoryReadiness(route) && !targetExists(route)) {
      options.onMissingTarget?.(route);
      options.onNavigate?.({ kind: "home" });
      return "missing_target";
    }
    options.onNavigate?.(route);
    return "navigated";
  };

  const handlePress = (rawId: string): NotificationPressOutcome => {
    const candidateUrl = notificationIdToUrl(rawId);
    const decision = evaluateExternalUrl(candidateUrl);
    if (!decision.allowed) {
      options.onRejected?.(decision.reason, decision.raw);
      return "rejected";
    }

    if (decision.action.kind === "pair-invite") {
      options.onPairInvite?.(decision.action.rawUrl, decision.action.inviteCode);
      return "pair_invite_queued";
    }

    if (decision.action.kind !== "navigate") {
      options.onRejected?.("disallowed_action", candidateUrl);
      return "rejected";
    }

    const route = decision.action.route;
    if (requiresDirectoryReadiness(route) && !isDirectoryReady()) {
      pendingSignal.set(route);
      return "queued";
    }

    return resolveAndRoute(route);
  };

  const flushIfReady = (): NotificationPressOutcome | null => {
    const pending = pendingSignal();
    if (!pending) return null;
    if (!isDirectoryReady()) return null;
    pendingSignal.set(null);
    return resolveAndRoute(pending);
  };

  return {
    handlePress,
    flushIfReady,
    pendingRoute: () => pendingSignal(),
    clearPending: () => pendingSignal.set(null),
  };
}
