import { test, expect } from "nsh/test";
import {
  authenticationAttemptMessage,
  extractCustomModels,
  findAuthenticationSource,
  findProviderPreferenceOverride,
  isAuthenticationAttemptTerminal,
  moveProviderIdInOrder,
  normalizeAuthenticationAttemptState,
  parseProviderPreferencesDto,
  resolveProviderStatus,
  withCustomModelsInProviderOptions,
} from "../providers/auth_status_projection";
import {
  formatCustomArgsText,
  formatCustomEnvText,
  parseCustomArgsText,
  parseCustomEnvText,
} from "../providers/shell_argv_env_parser";
import {
  buildCustomAcpConfigJson,
  parseCustomAcpConfigJson,
  validateCustomAcpCommand,
} from "../providers/custom_acp_codec";
import {
  parseBackgroundProcessesSnapshot,
  summarizeBackgroundProcesses,
} from "../composer/background_processes";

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

test("provider preferences parsing, custom args/env formatting, and order moves", () => {
  const parsed = parseProviderPreferencesDto({
    order: ["omp", "pi"],
    overridesJson: JSON.stringify({
      omp: {
        enabled: true,
        defaultModel: "claude-sonnet-4-5",
        defaultMode: "write",
        defaultThinking: "high",
        customArgs: ["--fast", "--flag with space"],
        customEnv: { FOO: "bar", BAZ: "1" },
      },
    }),
  });
  expect(parsed.order).toEqual(["omp", "pi"]);
  const ov = findProviderPreferenceOverride(parsed, "omp");
  expect(ov?.defaultModel).toBe("claude-sonnet-4-5");
  expect(ov?.defaultMode).toBe("write");
  expect(ov?.defaultThinking).toBe("high");
  expect(formatCustomArgsText(ov?.customArgs)).toBe('--fast "--flag with space"');
  expect(parseCustomArgsText('--fast "--flag with space"')).toEqual([
    "--fast",
    "--flag with space",
  ]);
  expect(formatCustomEnvText(ov?.customEnv)).toBe("BAZ=1\nFOO=bar");
  expect(parseCustomEnvText("FOO=bar\nBAZ='1'")).toEqual({
    ok: true,
    env: { FOO: "bar", BAZ: "1" },
  });
  expect(parseCustomEnvText("BADLINE").ok).toBe(false);
  expect(moveProviderIdInOrder(["a", "b", "c"], "b", "up")).toEqual(["b", "a", "c"]);
  expect(moveProviderIdInOrder(["a", "b", "c"], "b", "down")).toEqual(["a", "c", "b"]);
  expect(moveProviderIdInOrder(["a", "b"], "a", "up")).toEqual(["a", "b"]);

  const withModels = withCustomModelsInProviderOptions({ foo: 1 }, [
    { id: "openai/gpt-5", label: "openai/gpt-5" },
  ]);
  expect(extractCustomModels({ providerOptions: withModels })).toEqual([
    { id: "openai/gpt-5", label: "openai/gpt-5" },
  ]);
  expect(withCustomModelsInProviderOptions(withModels, [])).toEqual({ foo: 1 });
  expect(withCustomModelsInProviderOptions(undefined, [])).toBe(undefined);
});

test("custom ACP command validation and JSON round-trip", () => {
  expect(validateCustomAcpCommand("")).toBe("empty");
  expect(validateCustomAcpCommand('"unclosed')).toBe("unclosedQuote");
  expect(validateCustomAcpCommand('my-cli ""')).toBe("emptyArgument");
  expect(validateCustomAcpCommand("~/bin/agent --acp")).toBe("homePath");
  expect(validateCustomAcpCommand("FOO=bar agent")).toBe("assignment");
  expect(validateCustomAcpCommand("/usr/local/bin/my-agent --acp")).toBe(null);

  const built = buildCustomAcpConfigJson({
    command: "/usr/local/bin/my-agent --acp",
    argsText: "--verbose",
    envText: "MY_KEY=secret",
    credentialsDirEnv: "MY_AGENT_HOME",
    workspaceOnlyCatalog: true,
  });
  expect(built.ok).toBe(true);
  if (built.ok) {
    const roundTrip = parseCustomAcpConfigJson(built.configJson);
    expect(roundTrip.command).toBe("/usr/local/bin/my-agent");
    expect(roundTrip.argsText).toBe("--acp --verbose");
    expect(roundTrip.envText).toBe("MY_KEY=secret");
    expect(roundTrip.credentialsDirEnv).toBe("MY_AGENT_HOME");
    expect(roundTrip.workspaceOnlyCatalog).toBe(true);
  }
});

test("resolveProviderStatus projects checking, disabled, notInstalled, requiresSetup, error, updateAvailable, and available", () => {
  const base = {
    provider: "omp",
    available: true,
    enabled: true,
    installed: true,
    requiresOptIn: true,
    requiresConfiguration: false,
    status: "ready",
    diagnostic: null,
  };
  expect(resolveProviderStatus({ entry: base, checking: true }).kind).toBe("checking");
  expect(
    resolveProviderStatus({
      entry: { ...base, enabled: false, available: false },
    }).kind,
  ).toBe("disabled");
  expect(
    resolveProviderStatus({
      entry: { ...base, installed: false, available: false, requiresOptIn: false },
      installInfo: { installed: false },
    }).kind,
  ).toBe("notInstalled");
  expect(
    resolveProviderStatus({
      entry: { ...base, available: false, requiresConfiguration: true },
    }).kind,
  ).toBe("requiresSetup");
  expect(
    resolveProviderStatus({
      entry: { ...base, available: false, status: "error", diagnostic: "CLI crashed" },
    }).kind,
  ).toBe("error");
  expect(
    resolveProviderStatus({
      entry: base,
      updateCheck: { updateAvailable: true, currentVersion: "1.0.0", latestVersion: "1.1.0" },
    }).kind,
  ).toBe("updateAvailable");
  expect(
    resolveProviderStatus({
      entry: base,
      snapshot: { available: true, models: [{ id: "m1" }, { id: "m2" }] },
    }).modelCount,
  ).toBe(2);
});

test("background processes projection drops malformed rows and summarizes active processes", () => {
  const items = parseBackgroundProcessesSnapshot({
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
  expect(summarizeBackgroundProcesses(items)).toEqual({ total: 2, active: 1, finished: 1 });
  expect(parseBackgroundProcessesSnapshot(null)).toEqual([]);
});
