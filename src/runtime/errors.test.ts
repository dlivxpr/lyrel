import { expect, test } from "nsh/test";
import { parseClientError, runWithClientErrorHandling } from "./errors";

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
