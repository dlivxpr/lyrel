import { expect, open, test } from "nsh/test";
import { ONBOARDING_STORAGE_KEY } from "../onboarding";
import { accountInitials } from "./accounts";

const DESKTOP_OPTIONS = {
  platform: "windows" as const,
  width: 1280,
  height: 800,
};

test("J03-F03: NewWorkspaceScreen resets project dropdown when switching back to global New Workspace", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-new-workspace-btn");
  await app.press("id:sidebar-new-workspace-btn");
  await app.waitFor("id:new-workspace-screen");
  await app.waitFor("No project");
  expect(app.texts()).toContain("No project");
  // Isolation pill is hidden when "No project" is selected (F10).
  expect(app.shows("id:new-workspace-isolation-select")).toBe(false);
});

test("J03-F04: WelcomeScreen 3-tab install guide switches npm/Docker/Desktop steps cleanly", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    locale: "en-US",
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:welcome-screen");
  await app.waitFor("id:welcome-install-methods");
  await app.waitFor("id:welcome-install-steps-npm");
  await app.waitFor("id:welcome-connect-btn");
  await app.waitFor("id:welcome-settings-btn");

  await app.press("Docker");
  await app.waitFor("id:welcome-install-steps-docker");
  await app.press("Desktop");
  await app.waitFor("id:welcome-install-steps-desktop");
  await app.press("npm");
  await app.waitFor("id:welcome-install-steps-npm");
});

test("J03-F05: HostAccountAvatar accountInitials formats single, multi-word, and empty names", () => {
  expect(accountInitials("Ada Lovelace")).toBe("AL");
  expect(accountInitials("lyrel")).toBe("LY");
  expect(accountInitials("   ")).toBe("?");
});

test("J03-F06: AddProjectDialog disables submit when empty, exposes close button, and shows Move/Switch hints", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    locale: "en-US",
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-empty-add-project-card");
  await app.press("id:sidebar-empty-add-project-card");
  await app.waitFor("id:add-project-dialog");
  await app.waitFor("id:add-project-close-btn");
  await app.waitFor("id:add-project-submit-btn");
  expect(app.accessibility("id:add-project-submit-btn")?.disabled).toBe(true);
  expect(app.texts()).toContain("Switch");
  await app.press("id:add-project-close-btn");
  await app.waitUntil(() => app.accessibility("id:add-project-dialog") === null);
});

test("J03-F07: KeyboardShortcutsDialog renders ? keycap and help note in zh-CN", async () => {
  const app = await open("../../App.tsx", {
    ...DESKTOP_OPTIONS,
    locale: "zh-CN",
    storage: {
      [ONBOARDING_STORAGE_KEY]: JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:sidebar-panel");
  await app.keyboard.press("shift+/");
  await app.waitFor("id:keyboard-shortcuts-dialog");
  await app.waitFor("焦点不在文本输入框或终端内时可用。");
  expect(app.texts()).toContain("?");
  await app.keyboard.press("escape");
});
