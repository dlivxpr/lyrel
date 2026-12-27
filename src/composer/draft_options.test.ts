import { expect, test } from "nsh/test";
import {
  parseProviderSnapshots,
  resolveAvailableModes,
  resolveAvailableModels,
  resolveAvailableThinkingOptions,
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
