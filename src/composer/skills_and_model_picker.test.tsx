import { Storage } from "nsh";
import { expect, open, test } from "nsh/test";
import { isSkillSelected } from "./AgentSkillsSelectionSheet";
import {
  LEGACY_SKILL_SELECTION_STORAGE_KEY,
  migrateLegacyAgentSkillsSelection,
} from "./legacy_skills_migration";
import { SKILLS_MODEL_FIXTURE_KEY } from "./SkillsAndModelFixture";

test("isSkillSelected evaluates all vs custom skill modes", () => {
  expect(isSkillSelected({ mode: "all" }, "git-review")).toBe(true);
  expect(isSkillSelected({ mode: "custom", skills: ["git-review"] }, "git-review")).toBe(true);
  expect(isSkillSelected({ mode: "custom", skills: ["git-review"] }, "lint-fix")).toBe(false);
});

test("migrateLegacyAgentSkillsSelection migrates custom arrays and deletes legacy storage key", async () => {
  await Storage.removeItem(LEGACY_SKILL_SELECTION_STORAGE_KEY);
  await Storage.setItem(
    LEGACY_SKILL_SELECTION_STORAGE_KEY,
    JSON.stringify({ mode: "custom", skills: ["git-review", "test-runner"] }),
  );

  const saved: unknown[] = [];
  const migrated = await migrateLegacyAgentSkillsSelection({
    importLegacyAgentSkillsSelection: async (selection) => {
      saved.push(selection);
    },
  });

  expect(migrated).toBe(true);
  expect(saved).toEqual([{ mode: "custom", skills: ["git-review", "test-runner"] }]);
  expect(await Storage.getItem(LEGACY_SKILL_SELECTION_STORAGE_KEY)).toBeNull();
});

test("migrateLegacyAgentSkillsSelection returns false when no legacy key exists", async () => {
  await Storage.removeItem(LEGACY_SKILL_SELECTION_STORAGE_KEY);
  let savedCount = 0;
  const migrated = await migrateLegacyAgentSkillsSelection({
    importLegacyAgentSkillsSelection: async () => {
      savedCount += 1;
    },
  });
  expect(migrated).toBe(false);
  expect(savedCount).toBe(0);
});

test("Desktop AgentSkillsSelectionSheet toggles custom skills and runs destructive confirmation AlertDialog", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        requireRemovalConfirmation: true,
      }),
    },
  });

  app.onDialog(() => "Remove");

  await app.waitFor("id:open-skills-sheet-btn");
  await app.press("id:open-skills-sheet-btn");
  await app.waitFor("id:skill-selection-all");

  // Uncheck "All skills" -> reveals selectable individual switches
  await app.press("id:skill-selection-all");
  await app.waitUntil(() => app.enabled("id:skill-selection-switch-lint-fix"));
  await app.press("id:skill-selection-switch-lint-fix");
  await app.press("id:skill-selection-save");

  // Destructive confirmation AlertDialog appears; confirming retries save with confirmedRemovals
  await app.waitUntil(() => app.dialogs().length >= 1, { timeout: 5_000 });
  expect(app.dialogs()[0].title).toBe("Remove deselected skills?");
  await app.wait(50);
  await app.waitUntil(() =>
    app.texts("id:saved-skills-readout").join("").includes("custom:git-review,test-runner:confirmed=lint-fix"),
  );

  app.quit();
});

test("Desktop ModelBrowserPopover keyboard navigation and AgentControls iconOnly density folding", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        density: "iconOnly",
      }),
    },
  });

  await app.waitFor("id:fixture-combined-model-selector");
  // In iconOnly density, AgentControls folds thinking/mode into controls-folded-trigger
  await app.waitFor("id:controls-folded-trigger");

  // Open CombinedModelSelector (ModelBrowserPopover on desktop) & verify unavailable provider error indicator
  await app.press("id:fixture-combined-model-selector");
  await app.waitFor("id:model-browser-search-input");
  // Non-mock session omits `mock` from rail; `layers` quick-profile button is only shown on active/hovered row, not inactive rows
  expect(app.shows("id:model-browser-rail-provider-mock")).toBe(false);
  await app.waitFor("id:model-browser-create-profile-claude-claude-sonnet-4");
  expect(app.shows("id:model-browser-create-profile-claude-kimi-for-coding-highspeed")).toBe(false);

  await app.waitFor("id:model-browser-rail-provider-codex");
  await app.press("id:model-browser-rail-provider-codex");
  await app.waitFor("API key missing");

  // Search for OpenCode model and select
  await app.type("id:model-browser-search-input", "OpenCode Fast");
  await app.waitFor("id:model-browser-search-item-opencode-oc-fast");
  await app.press("id:model-browser-search-item-opencode-oc-fast");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("opencode:oc-fast"),
  );

  // `+` menu strictly contains Paseo's 3 upward attachment items
  await app.press("id:composer-plus-menu-btn");
  await app.waitFor("Add image");
  await app.waitFor("Add issue or PR");
  await app.waitFor("Upload file");
  expect(app.shows("Profiles")).toBe(false);
  expect(app.shows("Refresh catalog")).toBe(false);

  app.quit();
});

test("Active mock session keeps mock provider in ModelBrowserPopover left rail", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        initialProvider: "mock",
        initialModel: "e2e-fast-stream",
      }),
    },
  });

  await app.waitFor("id:fixture-combined-model-selector");
  await app.press("id:fixture-combined-model-selector");
  await app.waitFor("id:model-browser-rail-provider-mock");
  await app.waitFor("Ten second stream");

  app.quit();
});

test("Full density AgentControls Thinking and Mode Selects anchor upward above triggers (cover=false)", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        density: "full",
        alignBottom: true,
      }),
    },
  });

  await app.waitFor("id:controls-thinking-select");
  const thinkingBtn = app.layout("id:controls-thinking-select");
  expect(thinkingBtn).not.toBeNull();
  await app.press("id:controls-thinking-select");
  await app.waitFor("High");
  const highOption = app.layout("High");
  expect(highOption).not.toBeNull();
  // With placement="top" and cover={false}, option popup renders strictly above the trigger button
  expect(highOption!.y).toBeLessThan(thinkingBtn!.y);
  await app.press("High");

  await app.waitFor("id:controls-mode-select");
  const modeBtn = app.layout("id:controls-mode-select");
  expect(modeBtn).not.toBeNull();
  await app.press("id:controls-mode-select");
  await app.waitFor("Plan");
  const planOption = app.layout("Plan");
  expect(planOption).not.toBeNull();
  expect(planOption!.y).toBeLessThan(modeBtn!.y);
  await app.press("Plan");

  app.quit();
});

test("Compact CombinedModelSelector (<600pt) renders AdaptiveModalSheet drill-down", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        compact: true,
      }),
    },
  });

  await app.waitFor("id:fixture-combined-model-selector");
  await app.press("id:fixture-combined-model-selector");
  await app.waitFor("id:model-search-all-input");

  await app.type("id:model-search-all-input", "Opus");
  await app.waitFor("Claude Opus 4");
  await app.press("Claude Opus 4");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("claude:claude-opus-4"),
  );

  app.quit();
});

test("OMP AgentControls renders thinking, mode (Full Access / Write Approval / Always Ask), and Fast toggle", async () => {
  const app = await open("./SkillsAndModelFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    locale: "en",
    storage: {
      [SKILLS_MODEL_FIXTURE_KEY]: JSON.stringify({
        density: "full",
        alignBottom: true,
        initialProvider: "omp",
        initialModel: "kimi-code/k3.1-pro",
        initialMode: "full",
        initialThinking: "high",
      }),
    },
  });

  await app.waitFor("id:controls-thinking-select");
  await app.waitFor("id:controls-mode-select");
  await app.waitFor("id:controls-toggle-fast_mode");

  // Toggle Fast mode on and verify selection state updates.
  await app.press("id:controls-toggle-fast_mode");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("fast=true"),
  );

  // Open mode selector and switch to Write Approval.
  await app.press("id:controls-mode-select");
  await app.waitFor("Write Approval");
  await app.press("Write Approval");
  await app.waitUntil(() =>
    app.texts("id:selected-model-readout").join("").includes("mode=write"),
  );

  app.quit();
});
