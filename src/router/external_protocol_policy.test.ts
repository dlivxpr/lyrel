import { expect, test } from "nsh/test";
import {
  clearPendingExternalAction,
  consumePendingExternalAction,
  evaluateExternalUrl,
  evaluateOpenFiles,
  evaluateSecondInstance,
  pendingExternalAction,
  recordPendingExternalAction,
  validateProjectDirectoryPath,
} from "./external_protocol_policy";

test("allows lyrel:// deep links across all canonical routes", () => {
  expect(evaluateExternalUrl("lyrel://")).toEqual({
    allowed: true,
    action: { kind: "navigate", route: { kind: "home" }, source: "lyrel-url" },
  });
  expect(evaluateExternalUrl("lyrel://h/host_1/workspace/ws_abc")).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "workspace", hostId: "host_1", workspaceId: "ws_abc" },
      source: "lyrel-url",
    },
  });
  expect(evaluateExternalUrl("lyrel://h/host_1/agent/ag_42?workspace=ws_abc")).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "agent", hostId: "host_1", agentId: "ag_42", workspaceId: "ws_abc" },
      source: "lyrel-url",
    },
  });
  expect(evaluateExternalUrl("lyrel://h/host_1/terminal/term_1")).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "terminal", hostId: "host_1", terminalId: "term_1" },
      source: "lyrel-url",
    },
  });
  expect(evaluateExternalUrl("lyrel://settings/devices")).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "settings", section: "devices" },
      source: "lyrel-url",
    },
  });
  expect(evaluateExternalUrl("lyrel://schedules")).toEqual({
    allowed: true,
    action: { kind: "navigate", route: { kind: "schedules" }, source: "lyrel-url" },
  });
  expect(evaluateExternalUrl("lyrel://plugin/my-plugin/main?tab=logs")).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "plugin", pluginId: "my-plugin", screenId: "main", query: { tab: "logs" } },
      source: "lyrel-url",
    },
  });
});

test("allows lyrel:// and backwards-compat paseo:// pairing invite links only", () => {
  const lyrelPair = evaluateExternalUrl("lyrel://pair?invite=inv_123&relay=wss%3A%2F%2Frelay.example");
  expect(lyrelPair.allowed).toBe(true);
  if (lyrelPair.allowed && lyrelPair.action.kind === "pair-invite") {
    expect(lyrelPair.action.scheme).toBe("lyrel");
    expect(lyrelPair.action.inviteCode).toBe("inv_123");
    expect(lyrelPair.action.source).toBe("lyrel-url");
  } else {
    throw new Error("Expected lyrel pair-invite action");
  }

  const paseoPair = evaluateExternalUrl("paseo://pair?invite=inv_legacy_9");
  expect(paseoPair.allowed).toBe(true);
  if (paseoPair.allowed && paseoPair.action.kind === "pair-invite") {
    expect(paseoPair.action.scheme).toBe("paseo");
    expect(paseoPair.action.inviteCode).toBe("inv_legacy_9");
    expect(paseoPair.action.source).toBe("paseo-compat");
  } else {
    throw new Error("Expected paseo pair-invite action");
  }

  const paseoInvite = evaluateExternalUrl("paseo://invite/inv_path_42");
  expect(paseoInvite.allowed).toBe(true);
  if (paseoInvite.allowed && paseoInvite.action.kind === "pair-invite") {
    expect(paseoInvite.action.inviteCode).toBe("inv_path_42");
  } else {
    throw new Error("Expected paseo invite path action");
  }

  // Non-pairing paseo:// routes are rejected by the centralized external protocol policy.
  expect(evaluateExternalUrl("paseo://settings")).toEqual({
    allowed: false,
    reason: "disallowed_action",
    raw: "paseo://settings",
  });
  expect(evaluateExternalUrl("paseo://exec/calc.exe")).toEqual({
    allowed: false,
    reason: "disallowed_action",
    raw: "paseo://exec/calc.exe",
  });
  expect(evaluateExternalUrl("paseo://pair")).toEqual({
    allowed: false,
    reason: "invalid_pairing_link",
    raw: "paseo://pair",
  });
});

test("hard-rejects unknown schemes, traversal, backslashes in URLs, control chars, and command execution", () => {
  const disallowedSchemes = [
    "javascript:alert(1)",
    "file:///etc/passwd",
    "data:text/html,<script>alert(1)</script>",
    "http://example.com",
    "https://example.com/h/a/workspace/b",
    "cmd://calc.exe",
    "powershell://Invoke-Expression",
    "vbscript:msgbox(1)",
    "ms-settings:notifications",
    "ftp://example.com/file",
  ];
  for (const url of disallowedSchemes) {
    const decision = evaluateExternalUrl(url);
    expect(decision.allowed).toBe(false);
    if (!decision.allowed) {
      expect(decision.reason).toBe("disallowed_scheme");
    }
  }

  expect(evaluateExternalUrl("lyrel://h/../workspace/ws_1").allowed).toBe(false);
  expect(evaluateExternalUrl("lyrel://h/local/workspace/..%2Fsecret").allowed).toBe(false);
  expect(evaluateExternalUrl("lyrel://h/local/workspace/foo%2e%2ebar").allowed).toBe(false);

  const backslashUrl = evaluateExternalUrl("lyrel://h/local\\admin/workspace/ws_1");
  expect(backslashUrl.allowed).toBe(false);
  if (!backslashUrl.allowed) {
    expect(backslashUrl.reason).toBe("backslash_in_url");
  }

  const encodedBackslash = evaluateExternalUrl("lyrel://h/local/workspace/ws%5c1");
  expect(encodedBackslash.allowed).toBe(false);
  if (!encodedBackslash.allowed) {
    expect(encodedBackslash.reason).toBe("backslash_in_url");
  }

  const nulUrl = evaluateExternalUrl("lyrel://h/local/workspace/ws_1\0evil");
  expect(nulUrl.allowed).toBe(false);
  if (!nulUrl.allowed) {
    expect(nulUrl.reason).toBe("control_char");
  }

  const crlfUrl = evaluateExternalUrl("lyrel://h/local/workspace/ws_1\r\nInjected: 1");
  expect(crlfUrl.allowed).toBe(false);
  if (!crlfUrl.allowed) {
    expect(crlfUrl.reason).toBe("control_char");
  }

  const execUrl = evaluateExternalUrl("lyrel://exec/whoami");
  expect(execUrl.allowed).toBe(false);
  if (!execUrl.allowed) {
    expect(execUrl.reason).toBe("command_execution_rejected");
  }

  const runCmdUrl = evaluateExternalUrl("lyrel://open?cmd=calc");
  expect(runCmdUrl.allowed).toBe(false);
  if (!runCmdUrl.allowed) {
    expect(runCmdUrl.reason).toBe("command_execution_rejected");
  }
});

test("accepts lyrel://open-project?dir=... and fragment-based #offer=/#connect= pairing links (SPC-05)", () => {
  const posixOpen = evaluateExternalUrl("lyrel://open-project?dir=%2Ftmp%2Fmy%20repo");
  expect(posixOpen).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "/tmp/my repo",
      source: "lyrel-url",
    },
  });

  const winOpen = evaluateExternalUrl(
    "lyrel://open-project?dir=%5C%5C%3F%5CC%3A%5CUsers%5Cdev%5Cmy%20repo",
  );
  expect(winOpen).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "C:\\Users\\dev\\my repo",
      source: "lyrel-url",
    },
  });

  expect(evaluateExternalUrl("paseo://open-project?dir=%2Ftmp%2Frepo").allowed).toBe(false);
  expect(evaluateExternalUrl("lyrel://open-project?dir=%5C%5Cserver%5Cshare").allowed).toBe(false);

  const lyrelOffer = evaluateExternalUrl("lyrel://pair#offer=eyJvZmZlciI6MX0");
  expect(lyrelOffer).toEqual({
    allowed: true,
    action: {
      kind: "pair-invite",
      scheme: "lyrel",
      rawUrl: "lyrel://pair#offer=eyJvZmZlciI6MX0",
      inviteCode: "eyJvZmZlciI6MX0",
      source: "lyrel-url",
    },
  });

  const paseoOffer = evaluateExternalUrl("paseo://pair#offer=eyJvZmZlciI6Mn0");
  expect(paseoOffer.allowed).toBe(true);
  if (paseoOffer.allowed && paseoOffer.action.kind === "pair-invite") {
    expect(paseoOffer.action.scheme).toBe("paseo");
    expect(paseoOffer.action.inviteCode).toBe("eyJvZmZlciI6Mn0");
  }

  const lyrelConnect = evaluateExternalUrl("lyrel://pair#connect=tok_connect_1");
  expect(lyrelConnect.allowed).toBe(true);
  if (lyrelConnect.allowed && lyrelConnect.action.kind === "pair-invite") {
    expect(lyrelConnect.action.inviteCode).toBe("tok_connect_1");
  }
});

test("validates Desktop project directory paths and rejects unsafe inputs", () => {
  expect(validateProjectDirectoryPath("C:\\Users\\dev\\repo")).toEqual({
    ok: true,
    path: "C:\\Users\\dev\\repo",
  });
  expect(validateProjectDirectoryPath("D:/projects/lyrel")).toEqual({
    ok: true,
    path: "D:/projects/lyrel",
  });
  expect(validateProjectDirectoryPath("/home/dev/lyrel")).toEqual({
    ok: true,
    path: "/home/dev/lyrel",
  });

  expect(validateProjectDirectoryPath("./relative").ok).toBe(false);
  expect(validateProjectDirectoryPath("C:\\Users\\dev\\..\\secret").ok).toBe(false);
  expect(validateProjectDirectoryPath("/home/dev/../etc").ok).toBe(false);
  expect(validateProjectDirectoryPath("\\\\server\\share\\repo").ok).toBe(false);
  expect(validateProjectDirectoryPath("C:\\repo\0evil").ok).toBe(false);
  expect(validateProjectDirectoryPath("C:\\repo;calc.exe").ok).toBe(false);
  expect(validateProjectDirectoryPath("C:\\repo && whoami").ok).toBe(false);
  expect(validateProjectDirectoryPath("javascript:alert(1)").ok).toBe(false);
  expect(validateProjectDirectoryPath("--exec=calc").ok).toBe(false);
});

test("evaluates secondInstance and openFiles args through centralized policy", () => {
  // J10-F01: Rust url::form_urlencoded encodes spaces as '+' in lyrel://open-project?dir=...
  const plusEncoded = evaluateExternalUrl(
    "lyrel://open-project?dir=C%3A%5CTemp%5Cmy+repo",
  );
  expect(plusEncoded).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "C:\\Temp\\my repo",
      source: "lyrel-url",
    },
  });

  // J10-F01: Skip Windows argv[0] executable path when forwarded to secondInstance
  expect(
    evaluateSecondInstance([
      "C:\\Program Files\\Lyrel\\lyrel.exe",
      "C:\\Users\\dev\\my repo",
    ]),
  ).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "C:\\Users\\dev\\my repo",
      source: "second-instance",
    },
  });

  expect(evaluateSecondInstance(["C:\\Users\\dev\\my-project"])).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "C:\\Users\\dev\\my-project",
      source: "second-instance",
    },
  });

  expect(evaluateSecondInstance(["/home/dev/my-project"])).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "/home/dev/my-project",
      source: "second-instance",
    },
  });

  expect(evaluateSecondInstance(["."], "C:\\Users\\dev\\cwd-repo")).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "C:\\Users\\dev\\cwd-repo",
      source: "second-instance",
    },
  });

  expect(evaluateSecondInstance(["lyrel://h/local/workspace/ws_7"])).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "workspace", hostId: "local", workspaceId: "ws_7" },
      source: "lyrel-url",
    },
  });

  expect(evaluateSecondInstance(["--route", "/settings/hosts"])).toEqual({
    allowed: true,
    action: {
      kind: "navigate",
      route: { kind: "settings", section: "hosts" },
      source: "launch-route",
    },
  });

  const pairLaunch = evaluateSecondInstance(["paseo://pair?invite=inv_abc"]);
  expect(pairLaunch.allowed).toBe(true);
  if (pairLaunch.allowed) {
    expect(pairLaunch.action.kind).toBe("pair-invite");
  }

  expect(evaluateSecondInstance(["--exec", "calc.exe"])).toEqual({
    allowed: false,
    reason: "command_execution_rejected",
    raw: "--exec",
  });

  expect(evaluateSecondInstance(["C:\\Users\\dev\\repo", "--exec", "calc.exe"])).toEqual({
    allowed: false,
    reason: "command_execution_rejected",
    raw: "--exec",
  });

  expect(evaluateSecondInstance(["/c", "dir"])).toEqual({
    allowed: false,
    reason: "command_execution_rejected",
    raw: "/c",
  });

  expect(evaluateSecondInstance(["javascript:alert(1)"])).toEqual({
    allowed: false,
    reason: "disallowed_scheme",
    raw: "javascript:alert(1)",
  });

  expect(evaluateOpenFiles(["/home/dev/opened-repo"])).toEqual({
    allowed: true,
    action: {
      kind: "open-project",
      dirPath: "/home/dev/opened-repo",
      source: "open-files",
    },
  });

  expect(evaluateOpenFiles(["/home/dev/../etc/passwd"]).allowed).toBe(false);
});

test("pending external action queue records, reads, and consumes cleanly", () => {
  clearPendingExternalAction();
  expect(pendingExternalAction()).toBe(null);

  recordPendingExternalAction({
    kind: "open-project",
    dirPath: "C:\\Users\\dev\\repo",
    source: "second-instance",
  });
  expect(pendingExternalAction()).toEqual({
    kind: "open-project",
    dirPath: "C:\\Users\\dev\\repo",
    source: "second-instance",
  });

  const consumed = consumePendingExternalAction();
  expect(consumed).toEqual({
    kind: "open-project",
    dirPath: "C:\\Users\\dev\\repo",
    source: "second-instance",
  });
  expect(pendingExternalAction()).toBe(null);
});
