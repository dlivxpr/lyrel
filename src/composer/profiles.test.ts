import { expect, test } from "nsh/test";
import { parseProviderSnapshots } from "./draft_options";
import {
  applyProfileOneShot,
  createAgentProfileStore,
} from "./profiles";

const CATALOGS = parseProviderSnapshots({
  payload: {
    snapshot: {
      entries: [
        {
          provider: "mock",
          available: true,
          catalog: {
            provider: "mock",
            available: true,
            capabilities: {},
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
            ],
            modes: [{ id: "load-test", label: "Load test" }],
            slashCommands: [],
          },
        },
      ],
    },
  },
});

test("AgentProfile CRUD creates, updates, persists, and deletes profiles", () => {
  const store = createAgentProfileStore();
  const created = store.create({
    name: "Fast Mock",
    description: "Default testing combo",
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: { verbose: true },
  });

  expect(store.list().length).toBe(1);
  expect(created.name).toBe("Fast Mock");

  const updated = store.update(created.id, {
    name: "Fast Mock Updated",
    thinking: "low",
  });
  expect(updated?.name).toBe("Fast Mock Updated");
  expect(updated?.thinking).toBe("low");

  const serialized = store.serialize();
  const hydrated = createAgentProfileStore();
  hydrated.hydrate(serialized);
  expect(hydrated.list().length).toBe(1);
  expect(hydrated.list()[0].name).toBe("Fast Mock Updated");

  expect(hydrated.remove(created.id)).toBe(true);
  expect(hydrated.list().length).toBe(0);
});

test("applying an AgentProfile performs a one-shot copy and immediately unbinds (no drift tracking)", () => {
  const store = createAgentProfileStore();
  const profile = store.create({
    name: "High Thinking Mock",
    provider: "mock",
    model: "five-minute-stream",
    mode: "load-test",
    thinking: "high",
    options: { nested: { flag: true } },
  });

  const copied = applyProfileOneShot(profile, CATALOGS);

  // Must carry ZERO profileId / binding metadata!
  expect("profileId" in (copied as unknown as Record<string, unknown>)).toBe(false);
  expect("sourceProfileId" in (copied as unknown as Record<string, unknown>)).toBe(false);
  expect(copied.provider).toBe("mock");
  expect(copied.thinking).toBe("high");

  // Mutating the copied draft selection must NOT mutate the saved profile.
  copied.thinking = "low";
  (copied.options.nested as { flag: boolean }).flag = false;

  const saved = store.get(profile.id);
  expect(saved?.thinking).toBe("high");
  expect((saved?.options.nested as { flag: boolean }).flag).toBe(true);
});
