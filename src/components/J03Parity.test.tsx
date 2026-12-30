import { expect, open, test } from "nsh/test";
import { ONBOARDING_STORAGE_KEY } from "../onboarding";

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
});
