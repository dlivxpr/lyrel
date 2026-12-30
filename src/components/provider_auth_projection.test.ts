import { test, expect } from "nsh/test";
import {
  authenticationAttemptMessage,
  findAuthenticationSource,
  isAuthenticationAttemptTerminal,
  normalizeAuthenticationAttemptState,
} from "./provider_auth_projection";
import { parseBackgroundWorkSnapshot, summarizeBackgroundWork } from "../composer/background_work";

test("provider auth projection matches source/plugin identity and terminal states", () => {
  const sources = [
    { id: "oauth-pi", pluginId: "pi", label: "Pi" },
    { id: "other", pluginId: "other" },
  ];
  expect(findAuthenticationSource(sources, "PI")?.id).toBe("oauth-pi");
  expect(findAuthenticationSource(sources, "missing")).toBe(null);
  expect(normalizeAuthenticationAttemptState("WAITING")).toBe("waiting");
  expect(normalizeAuthenticationAttemptState("future_state")).toBe("unknown");
  expect(isAuthenticationAttemptTerminal("expired")).toBe(true);
  expect(isAuthenticationAttemptTerminal("pending")).toBe(false);
  expect(authenticationAttemptMessage({ id: "a", error: "bad code" }, "unsupported")).toBe("bad code");
  expect(authenticationAttemptMessage(null, "unsupported")).toBe("unsupported");
});

test("background work projection drops malformed rows and summarizes active work", () => {
  const items = parseBackgroundWorkSnapshot({
    tasks: [
      { id: "shell-1", command: "npm test", status: "running", startedAt: "2026-12-30T00:00:00Z" },
      { id: "monitor-1", summary: "watch logs", status: "succeeded", exitCode: 0 },
      { id: "missing-summary", status: "waiting" },
      { id: "", summary: "ignored", status: "failed" },
    ],
  });
  expect(items).toEqual([
    { id: "shell-1", summary: "npm test", status: "running", startedAt: "2026-12-30T00:00:00Z", exitCode: null },
    { id: "monitor-1", summary: "watch logs", status: "succeeded", startedAt: null, exitCode: 0 },
  ]);
  expect(summarizeBackgroundWork(items)).toEqual({ total: 2, active: 1, finished: 1 });
  expect(parseBackgroundWorkSnapshot(null)).toEqual([]);
});
