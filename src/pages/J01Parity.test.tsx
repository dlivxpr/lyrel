import { expect, open, test } from "nsh/test";
import { APPEARANCE_STORAGE_KEY } from "../store/appearance_store";
import { ONBOARDING_STORAGE_KEY } from "../onboarding";

const DESKTOP_OPTIONS = {
  platform: "windows" as const,
  width: 1280,
  height: 800,
};

const SKIPPED_ONBOARDING_STORAGE = {
  [ONBOARDING_STORAGE_KEY]: JSON.stringify({
    status: "skipped",
    currentStep: 0,
    updatedAtMs: 0,
  }),
};

test("J01-F02: themeToggle command syncs Settings Appearance active theme card and persists", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      ...SKIPPED_ONBOARDING_STORAGE,
      [APPEARANCE_STORAGE_KEY]: JSON.stringify({
        theme: "dark",
        uiFontSize: 14,
        contentFontSize: 15,
        codeFontSize: 12,
        uiFontFamily: "",
        codeFontFamily: "",
        syntaxTheme: "auto",
        contentWidth: "default",
      }),
    },
  });

  await app.waitFor("id:sidebar-search-btn");
  await app.press("id:sidebar-search-btn");
  await app.waitFor("id:command-center-command");
  await app.type("label:Search commands and Workspaces...", "Switch theme");
  await app.waitFor("Switch theme");
  await app.press("Switch theme");
  await app.waitFor("Light");
  await app.press("Light");
  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-nav-appearance");
  await app.press("id:settings-nav-appearance");
  await app.waitFor("id:settings-theme-card-light");
  expect(app.accessibility("id:settings-theme-card-light")?.selected).toBe(true);

  const persisted = JSON.parse(app.storage()[APPEARANCE_STORAGE_KEY] ?? "{}") as {
    theme?: string;
  };
  expect(persisted.theme).toBe("light");
});

test("J01-F03: closing reopened OnboardingWizard preserves completed persistence status", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "completed",
        currentStep: 2,
        updatedAtMs: 12345,
      }),
    },
  });

  await app.waitFor("id:sidebar-settings-btn");
  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-reopen-onboarding-btn");
  await app.press("id:settings-reopen-onboarding-btn");
  await app.waitFor("id:onboarding-wizard-skip-btn");
  await app.press("id:onboarding-wizard-skip-btn");
  await app.waitUntil(() => app.accessibility("id:onboarding-wizard-dialog") === null);

  const persisted = JSON.parse(app.storage()[ONBOARDING_STORAGE_KEY] ?? "{}") as {
    status?: string;
  };
  expect(persisted.status).toBe("completed");
});

test("J01-F04: Appearance numeric font size input allows clearing and typing two-digit values", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      ...SKIPPED_ONBOARDING_STORAGE,
    },
  });

  await app.waitFor("id:sidebar-settings-btn");
  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-nav-appearance");
  await app.press("id:settings-nav-appearance");
  await app.waitFor("id:settings-ui-font-size");

  await app.clear("id:settings-ui-font-size");
  await app.type("id:settings-ui-font-size", "1");
  expect(app.value("id:settings-ui-font-size")).toBe("1");

  await app.type("id:settings-ui-font-size", "6");
  expect(app.value("id:settings-ui-font-size")).toBe("16");
  const persisted = JSON.parse(app.storage()[APPEARANCE_STORAGE_KEY] ?? "{}") as {
    uiFontSize?: number;
  };
  expect(persisted.uiFontSize).toBe(16);
});

test("J01-F05: Appearance system theme card renders split preview and syntax preview reacts to theme", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      ...SKIPPED_ONBOARDING_STORAGE,
    },
  });

  await app.waitFor("id:sidebar-settings-btn");
  await app.press("id:sidebar-settings-btn");
  await app.waitFor("id:settings-nav-appearance");
  await app.press("id:settings-nav-appearance");
  await app.waitFor("id:settings-theme-card-system-split");
  await app.waitFor("id:settings-syntax-preview-code");
  await app.press("id:settings-syntax-theme-select");
  await app.waitFor("Dracula");
  await app.press("Dracula");
  await app.waitUntil(() => {
    const persisted = JSON.parse(app.storage()[APPEARANCE_STORAGE_KEY] ?? "{}") as {
      syntaxTheme?: string;
    };
    return persisted.syntaxTheme === "dracula";
  });
});
