import { expect, open, test } from "nsh/test";
import { ONBOARDING_FIXTURE_MODE_KEY } from "./OnboardingFixture";
import { ONBOARDING_STORAGE_KEY, parseOnboardingState, shouldShowOnboardingOnLaunch } from "./storage";

test("onboarding opens only for a connected, hydrated, empty desktop directory", () => {
  const pending = parseOnboardingState(null);
  const ready = {
    isConnected: true,
    hasHydratedWorkspaces: true,
    hasProjects: false,
    isMobile: false,
  };
  expect(shouldShowOnboardingOnLaunch(pending, ready)).toBe(true);
  expect(shouldShowOnboardingOnLaunch(pending, { ...ready, isConnected: false })).toBe(false);
  expect(shouldShowOnboardingOnLaunch(pending, { ...ready, hasHydratedWorkspaces: false })).toBe(false);
  expect(shouldShowOnboardingOnLaunch(pending, { ...ready, hasProjects: true })).toBe(false);
  expect(shouldShowOnboardingOnLaunch(pending, { ...ready, isMobile: true })).toBe(false);
  expect(shouldShowOnboardingOnLaunch({ ...pending, status: "completed" }, ready)).toBe(false);
  expect(shouldShowOnboardingOnLaunch({ ...pending, status: "skipped" }, ready)).toBe(false);
});

function hasText(app: { texts(selector?: string | null): string[] }, needle: string): boolean {
  return app.texts().some((line) => line.includes(needle));
}

test("desktop five-step onboarding exposes functional provider, project, orchestration, and mobile controls", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "modern_five_step" },
  });
  await app.waitFor("id:onboarding-wizard-step-appearance");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-providers");
  await app.press("id:onboarding-wizard-providers-sort-btn");
  await app.press("id:onboarding-wizard-provider-details-claude");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-projects");
  await app.press("id:onboarding-wizard-projects-add-btn");
  await app.waitUntil(() => hasText(app, "event=project-picker-opened"));
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-orchestration");
  await app.press("id:onboarding-wizard-orchestration-tools-switch");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-mobile");
  await app.press("id:onboarding-wizard-back-btn");
  await app.waitFor("id:onboarding-wizard-step-orchestration");
});

test("mobile onboarding excludes the desktop-only fifth step", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "modern_five_step" },
  });
  await app.waitFor("id:onboarding-wizard-step-appearance");
  expect(app.shows("id:onboarding-wizard-step-tab-4")).toBe(false);
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-providers");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-projects");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-orchestration");
  await app.waitFor("id:onboarding-wizard-finish-btn");
  expect(app.shows("id:onboarding-wizard-step-mobile")).toBe(false);
});

test("windows desktop: Onboarding steps 1->2->3 (Providers, managed Daemon start/stop, Relay pairing) and Finish", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "desktop_normal" },
  });

  await app.waitFor("id:onboarding-wizard-dialog");
  await app.waitFor("id:onboarding-wizard-step-providers");

  // Step 1: Provider CLI detection shows available & unavailable with install hint.
  await app.waitFor("id:onboarding-wizard-provider-claude");
  await app.waitFor("id:onboarding-wizard-provider-codex");
  expect(hasText(app, "Available")).toBe(true);
  expect(hasText(app, "Not detected")).toBe(true);
  expect(hasText(app, "npm install -g @openai/codex")).toBe(true);

  // Advance to Step 2: Local Daemon probe -> start -> stop.
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-daemon");
  await app.waitFor("id:onboarding-wizard-daemon-start-btn");
  await app.press("id:onboarding-wizard-daemon-start-btn");
  await app.waitFor("id:onboarding-wizard-daemon-stop-btn");
  expect(hasText(app, "Running (managed)")).toBe(true);
  expect(hasText(app, "127.0.0.1:6789")).toBe(true);

  await app.press("id:onboarding-wizard-daemon-stop-btn");
  await app.waitFor("id:onboarding-wizard-daemon-start-btn");
  expect(hasText(app, "Not running")).toBe(true);

  // Advance to Step 3: Optional Relay pairing reuses AddHostPairingPanel.
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-relay");
  await app.waitFor("id:onboarding-wizard-pairing-panel");

  // Finish persists completion and closes wizard.
  await app.press("id:onboarding-wizard-finish-btn");
  await app.waitUntil(() => !app.shows("id:onboarding-wizard-dialog"));
  await app.waitUntil(() => hasText(app, "event=completed"));
});

test("windows desktop: external attach-only Daemon is protected and Skip closes in one click", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "desktop_external_daemon" },
  });

  await app.waitFor("id:onboarding-wizard-dialog");
  await app.waitFor("id:onboarding-wizard-daemon-attach-only-notice");
  expect(app.shows("id:onboarding-wizard-daemon-stop-btn")).toBe(false);
  expect(app.shows("id:onboarding-wizard-daemon-start-btn")).toBe(false);

  // One-click skip dismisses immediately.
  await app.press("id:onboarding-wizard-skip-btn");
  await app.waitUntil(() => !app.shows("id:onboarding-wizard-dialog"));
  await app.waitUntil(() => hasText(app, "event=skipped"));

  // Re-open works cleanly.
  await app.press("id:onboarding-fixture-reopen-btn");
  await app.waitFor("id:onboarding-wizard-dialog");
});

test("ios mobile (390x844): renders Onboarding as Sheet with honest local Daemon unavailable notice", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "mobile_unavailable" },
  });

  await app.waitFor("id:onboarding-wizard-body");
  await app.waitFor("id:onboarding-wizard-daemon-unavailable-notice");
  expect(app.shows("id:onboarding-wizard-dialog")).toBe(false);
  expect(app.shows("id:onboarding-wizard-daemon-start-btn")).toBe(false);

  await app.press("id:onboarding-wizard-skip-btn");
  await app.waitUntil(() => !app.shows("id:onboarding-wizard-body"));
});

test("android mobile (412x915): renders Onboarding Sheet and allows navigating steps + finish", async () => {
  const app = await open("./OnboardingFixture.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: { [ONBOARDING_FIXTURE_MODE_KEY]: "desktop_normal" },
  });

  await app.waitFor("id:onboarding-wizard-body");
  expect(app.shows("id:onboarding-wizard-dialog")).toBe(false);
  await app.waitFor("id:onboarding-wizard-step-providers");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-daemon-unavailable-notice");
  await app.press("id:onboarding-wizard-next-btn");
  await app.waitFor("id:onboarding-wizard-step-relay");
  await app.press("id:onboarding-wizard-finish-btn");
  await app.waitUntil(() => !app.shows("id:onboarding-wizard-body"));
});

test("App.tsx with zero Hosts shows Welcome and can open onboarding from Settings About", async () => {
  const app = await open("../../App.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    storage: {
      // Fresh uncompleted state (no saved entry).
      [ONBOARDING_STORAGE_KEY]: "",
    },
  });

  await app.waitFor("id:welcome-screen");
  expect(app.shows("id:onboarding-wizard-dialog")).toBe(false);

  await app.press("id:welcome-connect-btn");
  await app.waitFor("id:settings-page");
  await app.press("id:settings-nav-about");
  await app.waitFor("id:settings-about-section-reopen-onboarding-btn");
  await app.press("id:settings-about-section-reopen-onboarding-btn");
  await app.waitFor("id:onboarding-wizard-dialog");
});
