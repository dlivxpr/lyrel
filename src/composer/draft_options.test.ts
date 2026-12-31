import { expect, test } from "nsh/test";
import {
  normalizeDraftOptions,
  parseProviderSnapshots,
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableThinkingOptions,
  resolveModelLabel,
  resolveProviderLabel,
  switchModel,
  switchProvider,
  type ProviderCatalogSnapshot,
} from "./draft_options";

const SAMPLE_DAEMON_SNAPSHOT = {
  payload: {
    snapshot: {
      cacheKey: "cwd:/tmp/demo",
      etag: "abc123",
      notModified: false,
      entries: [
        {
          provider: "mock",
          cacheKey: "cwd:/tmp/demo",
          contentHash: "h1",
          fetchedAt: "2026-12-26T00:00:00Z",
          available: true,
          catalog: {
            provider: "mock",
            available: true,
            capabilities: {
              supportsStreaming: true,
              supportsSessionPersistence: true,
              supportsSessionListing: true,
              supportsDynamicModes: false,
              supportsMcpServers: false,
              supportsReasoningStream: true,
              supportsToolInvocations: true,
              supportsRewindConversation: true,
              supportsRewindFiles: true,
              supportsRewindBoth: true,
            },
            models: [
              {
                provider: "mock",
                id: "five-minute-stream",
                label: "Five minute stream",
                isDefault: true,
                isSelectable: true,
                thinkingOptions: [
                  { id: "low", label: "Low", isDefault: true },
                  { id: "high", label: "High" },
                ],
                defaultThinkingOptionId: "low",
              },
              {
                provider: "mock",
                id: "max-only-thinking-stream",
                label: "Max-only thinking",
                isSelectable: true,
                thinkingOptions: [{ id: "max", label: "Max", isDefault: true }],
                defaultThinkingOptionId: "max",
              },
            ],
            modes: [{ id: "load-test", label: "Load test" }],
            slashCommands: [
              {
                name: "mock",
                description: "Reply without starting a turn",
                argumentHint: "handled-command",
                kind: "command",
              },
            ],
          },
        },
        {
          provider: "alt-daemon-provider",
          cacheKey: "cwd:/tmp/demo",
          contentHash: "h2",
          fetchedAt: "2026-12-26T00:00:00Z",
          available: true,
          catalog: {
            provider: "alt-daemon-provider",
            available: true,
            capabilities: {
              supportsStreaming: true,
              supportsSessionPersistence: false,
              supportsSessionListing: false,
              supportsDynamicModes: true,
              supportsMcpServers: false,
              supportsReasoningStream: false,
              supportsToolInvocations: true,
              supportsRewindConversation: false,
              supportsRewindFiles: false,
              supportsRewindBoth: false,
            },
            models: [
              {
                provider: "alt-daemon-provider",
                id: "alt-model-1",
                label: "Alt Model 1",
                isDefault: true,
                isSelectable: true,
                thinkingOptions: [],
                defaultThinkingOptionId: null,
              },
            ],
            modes: [{ id: "strict", label: "Strict" }],
            slashCommands: [],
            controls: [
              {
                key: "serviceTier",
                label: "Service Tier",
                kind: "select",
                defaultValue: "standard",
                options: [
                  { value: "standard", label: "Standard" },
                  { value: "priority", label: "Priority" },
                ],
              },
            ],
          },
        },
      ],
    },
  },
};

test("parseProviderSnapshots extracts strictly daemon-supplied catalogs", () => {
  const catalogs = parseProviderSnapshots(SAMPLE_DAEMON_SNAPSHOT);
  expect(catalogs.length).toBe(2);
  expect(catalogs[0].provider).toBe("mock");
  expect(resolveAvailableModels(catalogs, "mock").map((m) => m.id)).toEqual([
    "five-minute-stream",
    "max-only-thinking-stream",
  ]);
  expect(resolveAvailableModes(catalogs, "mock").map((m) => m.id)).toEqual([
    "load-test",
  ]);
  expect(
    resolveAvailableThinkingOptions(catalogs, "mock", "five-minute-stream").map((t) => t.id),
  ).toEqual(["low", "high"]);
  expect(parseProviderSnapshots({})).toEqual([]);
});

test("switching provider automatically resets incompatible model, mode, thinking, and provider-native options", () => {
  const catalogs: ProviderCatalogSnapshot[] = parseProviderSnapshots(SAMPLE_DAEMON_SNAPSHOT);

  const initial = {
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: { mockOnlyFlag: true },
  };

  const switched = switchProvider(catalogs, initial, "alt-daemon-provider");
  expect(switched.provider).toBe("alt-daemon-provider");
  expect(switched.model).toBe("alt-model-1");
  expect(switched.mode).toBe("strict");
  expect(switched.thinking).toBeNull();
  expect(switched.options).toEqual({ serviceTier: "standard" });
  expect("mockOnlyFlag" in switched.options).toBe(false);

  // Switch back to mock -> resets to mock defaults and drops alt options.
  const backToMock = switchProvider(catalogs, switched, "mock");
  expect(backToMock.provider).toBe("mock");
  expect(backToMock.model).toBe("five-minute-stream");
  expect(backToMock.mode).toBe("load-test");
  expect(backToMock.thinking).toBe("low");
  expect(backToMock.options).toEqual({});
});

test("switching model resets incompatible thinking option to new model default", () => {
  const catalogs = parseProviderSnapshots(SAMPLE_DAEMON_SNAPSHOT);
  const current = {
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: {},
  };

  const next = switchModel(catalogs, current, "max-only-thinking-stream");
  expect(next.model).toBe("max-only-thinking-stream");
  expect(next.thinking).toBe("max");
});

test("parseProviderSnapshots preserves unavailable providers, error reasons, and instance metadata", () => {
  const catalogs = parseProviderSnapshots({
    payload: {
      snapshot: {
        entries: [
          {
            provider: "claude-work",
            extends: "claude",
            displayName: "Claude Work",
            catalogRefresh: "background",
            available: false,
            error: "CLI binary not found on PATH",
            catalog: null,
          },
        ],
      },
    },
  });
  expect(catalogs.length).toBe(1);
  expect(catalogs[0].provider).toBe("claude-work");
  expect(catalogs[0].available).toBe(false);
  expect(catalogs[0].extends).toBe("claude");
  expect(catalogs[0].displayName).toBe("Claude Work");
  expect(catalogs[0].error).toBe("CLI binary not found on PATH");
  expect(catalogs[0].models).toEqual([]);
});

test("parseProviderSnapshots reads label/defaultModeId and switchProvider prefers defaultModeId", () => {
  const catalogs = parseProviderSnapshots({
    payload: {
      snapshot: {
        entries: [
          {
            provider: "antigravity",
            label: "Antigravity",
            defaultModeId: "full-access",
            enabled: true,
            installed: true,
            catalogRefresh: "on_demand",
            available: true,
            catalog: {
              provider: "antigravity",
              available: true,
              capabilities: { supportsStreaming: true },
              models: [
                {
                  provider: "antigravity",
                  id: "gemini-3-pro",
                  label: "Gemini 3 Pro",
                  isDefault: true,
                  isSelectable: true,
                  thinkingOptions: [
                    { id: "low", label: "Low", isDefault: true },
                    { id: "high", label: "High" },
                  ],
                  defaultThinkingOptionId: "low",
                },
                {
                  provider: "antigravity",
                  id: "gemini-flash-no-think",
                  label: "Gemini Flash",
                  isSelectable: true,
                  thinkingOptions: [],
                },
              ],
              modes: [
                { id: "default", label: "Default" },
                { id: "full-access", label: "Full access" },
              ],
            },
          },
        ],
      },
    },
  });

  expect(resolveProviderLabel(catalogs, "antigravity")).toBe("Antigravity");
  expect(resolveModelLabel(catalogs, "antigravity", "gemini-3-pro")).toBe("Gemini 3 Pro");

  const switched = switchProvider(catalogs, {
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: {},
  }, "antigravity");
  expect(switched.mode).toBe("full-access");
  expect(switched.model).toBe("gemini-3-pro");
  expect(switched.thinking).toBe("low");

  const noThink = switchModel(catalogs, switched, "gemini-flash-no-think");
  expect(noThink.model).toBe("gemini-flash-no-think");
  expect(noThink.thinking).toBeNull();
});

test("normalizeDraftOptions preserves hydrated model/thinking when on_demand catalog has cold empty models", () => {
  const coldCatalogs = parseProviderSnapshots({
    payload: {
      snapshot: {
        entries: [
          {
            provider: "kimi",
            label: "Kimi",
            enabled: true,
            installed: true,
            catalogRefresh: "on_demand",
            available: false,
            status: "ready",
            catalog: null,
          },
        ],
      },
    },
  });

  const normalized = normalizeDraftOptions(coldCatalogs, {
    provider: "kimi",
    model: "kimi-k2-thinking",
    mode: "default",
    thinking: "enabled",
    options: { custom: true },
  });
  expect(normalized.provider).toBe("kimi");
  expect(normalized.model).toBe("kimi-k2-thinking");
  expect(normalized.mode).toBe("default");
  expect(normalized.thinking).toBe("enabled");
  expect(normalized.options).toEqual({ custom: true });
});

test("resolveProviderLabel normalizes raw daemon identifiers to canonical Paseo labels while preserving custom instance names", () => {
  const catalogs = parseProviderSnapshots({
    payload: {
      snapshot: {
        entries: [
          { provider: "omp", label: "Oh My Pi", displayName: "oh-my-pi", available: true },
          { provider: "claude", label: "Claude", displayName: "Claude Code", available: true },
          { provider: "kimi", displayName: "kimi", available: true },
          { provider: "pi", displayName: "pi", available: true },
          { provider: "opencode", displayName: "opencode", available: true },
          { provider: "antigravity", displayName: "antigravity", available: false },
          { provider: "claude-work", extends: "claude", label: "Claude", displayName: "Claude Work", available: true },
        ],
      },
    },
  });

  expect(resolveProviderLabel(catalogs, "omp")).toBe("Oh My Pi");
  expect(resolveProviderLabel(catalogs, "oh-my-pi")).toBe("Oh My Pi");
  expect(resolveProviderLabel(catalogs, "claude")).toBe("Claude");
  expect(resolveProviderLabel(catalogs, "claude-code")).toBe("Claude");
  expect(resolveProviderLabel(catalogs, "kimi")).toBe("Kimi");
  expect(resolveProviderLabel(catalogs, "pi")).toBe("Pi");
  expect(resolveProviderLabel(catalogs, "opencode")).toBe("OpenCode");
  expect(resolveProviderLabel(catalogs, "antigravity")).toBe("Antigravity");
  expect(resolveProviderLabel(catalogs, "claude-work")).toBe("Claude Work");
});
