import { expect, test } from "nsh/test";
import {
  classifyConnectedHostStatus,
  classifyHubStatus,
  extractRouteProvenance,
  formatRetryBackoff,
  hasHubExecutePermission,
  isIdentityConflictError,
  isSshTunnelSupportedOnPlatform,
  normalizeHubState,
  validateConnectedHostConnection,
} from "./helpers";

test("SSH tunnel platform gating allows desktop native and rejects mobile/web", () => {
  expect(isSshTunnelSupportedOnPlatform({ desktop: true, os: "windows" })).toBe(true);
  expect(isSshTunnelSupportedOnPlatform({ desktop: true, os: "macos" })).toBe(true);
  expect(isSshTunnelSupportedOnPlatform({ desktop: true, os: "linux" })).toBe(true);
  expect(isSshTunnelSupportedOnPlatform({ desktop: true, os: "web" })).toBe(false);
  expect(isSshTunnelSupportedOnPlatform({ desktop: false, os: "ios" })).toBe(false);
  expect(isSshTunnelSupportedOnPlatform({ desktop: false, os: "android" })).toBe(false);
  expect(isSshTunnelSupportedOnPlatform({ desktop: false, os: "web" })).toBe(false);
});

test("validateConnectedHostConnection validates Direct WS, Relay, and SSH tunnel rules", () => {
  const desktop = { desktop: true, os: "windows" };
  const ios = { desktop: false, os: "ios" };
  const web = { desktop: true, os: "web" };

  // Direct WS
  expect(validateConnectedHostConnection("directWs", "ws://127.0.0.1:6789/ws", desktop).ok).toBe(true);
  expect(validateConnectedHostConnection("directWs", "wss://dev.example.com/ws", ios).ok).toBe(true);
  expect(validateConnectedHostConnection("directWs", "http://127.0.0.1:6789", desktop).ok).toBe(false);
  expect(validateConnectedHostConnection("directWs", "", desktop).ok).toBe(false);

  // Relay (must enforce protected security mode when explicitly set)
  expect(
    validateConnectedHostConnection("relay", "relay://relay.example.com:443/srv_1?security=protected", ios).ok,
  ).toBe(true);
  expect(
    validateConnectedHostConnection("relay", "relay://relay.example.com:443/srv_1?security=legacy", desktop).ok,
  ).toBe(false);
  expect(validateConnectedHostConnection("relay", "ws://127.0.0.1:6789/ws", desktop).ok).toBe(false);

  // SSH tunnel (desktop only, rejects embedded passwords and fragments)
  expect(validateConnectedHostConnection("sshTunnel", "ssh://dev@buildbox.internal:22", desktop).ok).toBe(true);
  expect(validateConnectedHostConnection("sshTunnel", "ssh://dev:secret@buildbox.internal:22", desktop).ok).toBe(false);
  expect(validateConnectedHostConnection("sshTunnel", "ssh://dev@buildbox.internal?password=nope", desktop).ok).toBe(false);
  expect(validateConnectedHostConnection("sshTunnel", "ssh://dev@buildbox.internal#frag", desktop).ok).toBe(false);

  const mobileSsh = validateConnectedHostConnection("sshTunnel", "ssh://dev@buildbox.internal", ios);
  expect(mobileSsh.ok).toBe(false);
  if (!mobileSsh.ok) {
    expect(mobileSsh.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  }

  const webSsh = validateConnectedHostConnection("sshTunnel", "ssh://dev@buildbox.internal", web);
  expect(webSsh.ok).toBe(false);
  if (!webSsh.ok) {
    expect(webSsh.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  }
});

test("isIdentityConflictError detects daemon identity conflict wire codes and aliases", () => {
  expect(isIdentityConflictError("server_id_mismatch", null)).toBe(true);
  expect(isIdentityConflictError("duplicate_host", null)).toBe(true);
  expect(isIdentityConflictError("self_host", null)).toBe(true);
  expect(isIdentityConflictError("auth_failed", null)).toBe(true);
  expect(isIdentityConflictError("identity_mismatch", null)).toBe(true);
  expect(isIdentityConflictError("duplicate_identity", null)).toBe(true);
  expect(isIdentityConflictError(null, "Remote daemon identity changed; explicit replaceIdentity is required")).toBe(true);
  expect(isIdentityConflictError("host_offline", "Connection refused")).toBe(false);
  expect(isIdentityConflictError(null, null)).toBe(false);
});

test("classifyConnectedHostStatus maps lifecycle states and disabled override", () => {
  expect(classifyConnectedHostStatus("online", true)).toEqual({ key: "connected", tone: "success" });
  expect(classifyConnectedHostStatus("connected", true)).toEqual({ key: "connected", tone: "success" });
  expect(classifyConnectedHostStatus("connecting", true)).toEqual({ key: "connecting", tone: "info" });
  expect(classifyConnectedHostStatus("offline", true)).toEqual({ key: "offline", tone: "warning" });
  expect(classifyConnectedHostStatus("error", true)).toEqual({ key: "error", tone: "destructive" });
  expect(classifyConnectedHostStatus("offline", false)).toEqual({ key: "disabled", tone: "muted" });
  expect(classifyConnectedHostStatus("disabled", true)).toEqual({ key: "disabled", tone: "muted" });
});

test("formatRetryBackoff produces concise relative timing without negative values", () => {
  const now = Date.parse("2026-12-27T12:00:00Z");
  expect(formatRetryBackoff(null, now)).toBe(null);
  expect(formatRetryBackoff("not-a-date", now)).toBe(null);
  expect(formatRetryBackoff("2026-12-27T12:00:15Z", now)).toBe("15s");
  expect(formatRetryBackoff("2026-12-27T12:02:05Z", now)).toBe("2m 5s");
  expect(formatRetryBackoff("2026-12-27T11:59:50Z", now)).toBe("now");
});

test("extractRouteProvenance parses route:<principal>:<serverId>:<producer>", () => {
  expect(extractRouteProvenance("route:acct%201:srv_b:owner")).toEqual({
    principal: "acct 1",
    serverId: "srv_b",
    producer: "owner",
  });
  expect(extractRouteProvenance("owner")).toBe(null);
});

test("classifyHubStatus splits 4403 permission mismatch from permanent revocation cleanly", () => {
  // Recoverable 4403 permission mismatch (daemon hint constant)
  expect(
    classifyHubStatus({
      state: "reconnecting",
      permissions: [],
      lastError: "Hub and daemon permissions differ. Update local Hub permissions (grant or revoke hub.execute) to align with enrollment.",
    }),
  ).toEqual({
    kind: "permission_mismatch",
    reason: "Hub and daemon permissions differ. Update local Hub permissions (grant or revoke hub.execute) to align with enrollment.",
  });

  // Recoverable 4403 permission mismatch (exact WS close reason)
  expect(
    classifyHubStatus({
      state: "reconnecting",
      permissions: ["hub.execute"],
      lastError: "daemon session permissions do not match enrollment",
    }),
  ).toEqual({
    kind: "permission_mismatch",
    reason: "daemon session permissions do not match enrollment",
  });

  // Permanent revocation (other 4403 or HTTP 401/403)
  expect(
    classifyHubStatus({
      state: "revoked",
      permissions: [],
      lastError: "Hub revoked this relationship",
    }),
  ).toEqual({
    kind: "revoked",
    reason: "Hub revoked this relationship",
  });

  // Transient error
  expect(
    classifyHubStatus({
      state: "reconnecting",
      permissions: [],
      lastError: "network timeout",
    }),
  ).toEqual({
    kind: "transient_error",
    reason: "network timeout",
  });

  // Healthy / clean
  expect(
    classifyHubStatus({
      state: "connected",
      permissions: ["hub.execute"],
      lastError: null,
    }),
  ).toEqual({ kind: "none", reason: null });
});

test("normalizeHubState and hasHubExecutePermission handle exact wire states", () => {
  expect(normalizeHubState("not_connected")).toBe("not_connected");
  expect(normalizeHubState("disconnected")).toBe("not_connected");
  expect(normalizeHubState("active")).toBe("connected");
  expect(normalizeHubState("pending")).toBe("connecting");
  expect(normalizeHubState("connected")).toBe("connected");
  expect(normalizeHubState("reconnecting")).toBe("reconnecting");
  expect(normalizeHubState("disconnecting")).toBe("disconnecting");
  expect(normalizeHubState("revoked")).toBe("revoked");

  expect(hasHubExecutePermission([])).toBe(false);
  expect(hasHubExecutePermission(["workspace.read"])).toBe(false);
  expect(hasHubExecutePermission(["hub.execute"])).toBe(true);
});
