import { expect, test } from "nsh/test";
import {
  getAccessDeniedGuidance,
  isAccessDeniedError,
  normalizeCapabilityKey,
  parseClientError,
  runWithClientErrorHandling,
  type CapabilityKey,
} from "./errors";

test("parses DAEMON_CONNECTION_LOST with unknown outcome and never marks retryable", () => {
  const err = new Error(
    'DAEMON_CONNECTION_LOST: {"code":"DAEMON_CONNECTION_LOST","message":"socket EOF","outcome":"unknown","serverId":"srv_42","requestId":"req_7","retryable":false}',
  );
  const parsed = parseClientError(err);
  expect(parsed.code).toBe("DAEMON_CONNECTION_LOST");
  expect(parsed.outcome).toBe("unknown");
  expect(parsed.serverId).toBe("srv_42");
  expect(parsed.requestId).toBe("req_7");
  expect(parsed.retryable).toBe(false);
  expect(parsed.userTitle).toContain("outcome unknown");
  expect(parsed.userDetail).toContain("srv_42");
});

test("parses NSH ERR_ACCESS_DENIED objects with permission and resource", async () => {
  const denied = Object.assign(new Error("Capability denied"), {
    code: "ERR_ACCESS_DENIED",
    permission: "network.hosts",
    resource: "blocked.example.com",
  });
  const result = await runWithClientErrorHandling(async () => {
    throw denied;
  });
  expect(result.ok).toBe(false);
  if (!result.ok) {
    expect(result.error.code).toBe("ERR_ACCESS_DENIED");
    expect(result.error.permission).toBe("network.hosts");
    expect(result.error.resource).toBe("blocked.example.com");
    expect(result.error.retryable).toBe(false);
    expect(result.error.userDetail).toContain("blocked.example.com");
  }
});

test("parses ERR_FEATURE_UNAVAILABLE_ON_PLATFORM and EXTERNAL_DAEMON_ATTACH_ONLY", () => {
  const unavailable = parseClientError(
    'ERR_FEATURE_UNAVAILABLE_ON_PLATFORM: {"code":"ERR_FEATURE_UNAVAILABLE_ON_PLATFORM","message":"DesktopDaemon.probe: unavailable on web","retryable":false}',
  );
  expect(unavailable.code).toBe("ERR_FEATURE_UNAVAILABLE_ON_PLATFORM");
  expect(unavailable.userTitle).toBe("Unavailable on this platform");

  const attachOnly = parseClientError(
    'EXTERNAL_DAEMON_ATTACH_ONLY: {"code":"EXTERNAL_DAEMON_ATTACH_ONLY","message":"refusing to stop","retryable":false}',
  );
  expect(attachOnly.code).toBe("EXTERNAL_DAEMON_ATTACH_ONLY");
  expect(attachOnly.userDetail).toContain("attach-only");
});

test("parseClientError redacts invite tokens, passwords, tokens, and tickets", () => {
  const secretInvite = "inv_SUPER_SECRET_999";
  const secretPassword = "pw_DO_NOT_DISPLAY_888";
  const structured = parseClientError(
    `RPC_FAILED: {"code":"RPC_FAILED","message":"dial failed relay://h/s?invite=${secretInvite}&password=${secretPassword}","retryable":false}`,
  );
  expect(structured.message).not.toContain(secretInvite);
  expect(structured.message).not.toContain(secretPassword);
  expect(structured.userDetail).not.toContain(secretInvite);
  expect(structured.userDetail).not.toContain(secretPassword);
  expect(structured.userDetail).toContain("invite=[redacted]");
  expect(structured.userDetail).toContain("password=[redacted]");

  const plain = parseClientError(
    `bad request token: "tok_abc123" ticket=tkt_xyz789`,
  );
  expect(plain.message).not.toContain("tok_abc123");
  expect(plain.message).not.toContain("tkt_xyz789");
  expect(plain.userDetail).toContain("[redacted]");
});

test("maps all ERR_ACCESS_DENIED capabilities to structured recoverable guidance", () => {
  const expectedKeys: CapabilityKey[] = [
    "clipboard",
    "picker",
    "notifications",
    "openUrl",
    "speech",
    "audio",
    "windows",
    "network",
    "application",
    "fallback",
  ];

  expect(normalizeCapabilityKey("network.hosts")).toBe("network");
  expect(normalizeCapabilityKey("network.sockets")).toBe("network");
  expect(normalizeCapabilityKey("openUrl.schemes")).toBe("openUrl");
  expect(normalizeCapabilityKey("clipboard")).toBe("clipboard");
  expect(normalizeCapabilityKey("unknown.custom")).toBe("fallback");
  expect(normalizeCapabilityKey(undefined)).toBe("fallback");

  for (const key of expectedKeys) {
    const permission = key === "fallback" ? "mystery.cap" : key;
    const denied = Object.assign(new Error(`Denied ${permission}`), {
      code: "ERR_ACCESS_DENIED",
      permission,
      resource: `res_${key}`,
    });
    expect(isAccessDeniedError(denied)).toBe(true);
    const parsed = parseClientError(denied);
    expect(parsed.code).toBe("ERR_ACCESS_DENIED");
    expect(parsed.capability).toBe(key);
    expect(parsed.userTitle.length).toBeGreaterThan(0);
    expect(parsed.userDetail).toContain(`res_${key}`);

    const guidance = getAccessDeniedGuidance(denied);
    expect(guidance.capability).toBe(key);
    expect(guidance.permission).toBe(permission);
    expect(guidance.resource).toBe(`res_${key}`);
    expect(guidance.titleKey).toBe(`permissions.capabilities.${key}.title`);
    expect(guidance.descriptionKey).toBe(`permissions.capabilities.${key}.description`);
    expect(guidance.recoveryKey).toBe(`permissions.capabilities.${key}.recovery`);
    expect(guidance.supportsAppSettings).toBe(
      key === "notifications" || key === "speech" || key === "audio" || key === "picker" || key === "clipboard" || key === "fallback",
    );
  }

  expect(isAccessDeniedError(new Error("boom"))).toBe(false);
});

test("parseClientError redacts pmcp_ tokens and Bearer headers", () => {
  const pmcp = "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abc";
  const truncated16 = "pmcp_0123456789abcdef";
  const truncated41 = "pmcp_0123456789abcdef_ABCDEFGHIJKLMNOPQRSTUVWX";
  const bearer = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.payload.sig";
  const parsed = parseClientError(
    `Authorization: Bearer ${bearer} failed using ${pmcp}, ${truncated16}, ${truncated41}, pmcp_ok`,
  );
  expect(parsed.message).not.toContain(pmcp);
  expect(parsed.message).not.toContain(truncated16);
  expect(parsed.message).not.toContain(truncated41);
  expect(parsed.message).not.toContain(bearer);
  expect(parsed.message).toContain("pmcp_ok");
  expect(parsed.userDetail).not.toContain(pmcp);
  expect(parsed.userDetail).not.toContain(truncated16);
  expect(parsed.userDetail).not.toContain(truncated41);
  expect(parsed.userDetail).not.toContain(bearer);
});
