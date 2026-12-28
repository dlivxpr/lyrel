import { expect, test } from "nsh/test";
import { resolveDefaultThinkingId } from "../components/NewWorkspaceScreen";
import type { ProviderCatalogSnapshot } from "./draft_options";

test("J04-F03: resolveDefaultThinkingId honors model.defaultThinkingOptionId over first option", () => {
  const catalogs: ProviderCatalogSnapshot[] = [
    {
      provider: "mock",
      available: true,
      models: [
        {
          id: "mock-1",
          provider: "mock",
          label: "Mock 1",
          isSelectable: true,
          defaultThinkingOptionId: "high",
          thinkingOptions: [
            { id: "off", label: "Off", isDefault: false },
            { id: "medium", label: "Medium", isDefault: false },
            { id: "high", label: "High", isDefault: false },
          ],
        },
      ],
      modes: [],
      capabilities: {
        supportsStreaming: true,
        supportsReasoningStream: true,
        supportsToolInvocations: true,
        supportsRewindConversation: true,
        supportsSteer: true,
      },
      slashCommands: [],
      controls: [],
    },
  ];
  expect(resolveDefaultThinkingId(catalogs, "mock", "mock-1")).toBe("high");
});
