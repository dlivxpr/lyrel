import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import {
  ABOUT_FIXTURE_MODE_KEY,
  ABOUT_FIXTURE_REDUCED_KEY,
  ABOUT_FIXTURE_THEME_KEY,
} from "./AboutDiagnosticsFixture";
import { NOTIF_FIXTURE_MODE_KEY } from "../notifications/NotificationsFixture";
import {
  ONBOARDING_FIXTURE_MODE_KEY,
  ONBOARDING_FIXTURE_REDUCED_KEY,
  ONBOARDING_FIXTURE_THEME_KEY,
} from "../onboarding/OnboardingFixture";

function shotDir(): string {
  return process.env.LYREL_VISUAL_CAPTURE_DIR || ".nsh/slice9-screenshots";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  fileName: string,
): Promise<boolean> {
  const dir = shotDir();
  const fullPath = `${dir}${sep()}${fileName}`;
  try {
    const bytes = await app.screenshot(fullPath);
    console.log(`[slice9-capture] saved ${fullPath} (${bytes.byteLength} bytes)`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    console.log(`[slice9-capture] error for ${fullPath}: ${msg}`);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    if (msg.includes("os error 3") || msg.includes("os error 2")) {
      const bytes = await app.screenshot();
      console.log(`[slice9-capture] fallback in-memory ${fileName} (${bytes.byteLength} bytes)`);
      return bytes.byteLength > 0;
    }
    throw err;
  }
}

test("Visual capture: Onboarding wizard (Providers, Daemon, External Daemon, Relay)", async () => {
  const cases = [
    {
      mode: "desktop_normal",
      colorScheme: "light" as const,
      reducedMotion: false,
      waitForId: "id:onboarding-wizard-provider-claude",
      file: "onboarding-providers-light-normal.png",
    },
    {
      mode: "desktop_normal",
      colorScheme: "dark" as const,
      reducedMotion: true,
      waitForId: "id:onboarding-wizard-provider-claude",
      file: "onboarding-providers-dark-reduced.png",
    },
    {
      mode: "desktop_daemon_step",
      colorScheme: "light" as const,
      reducedMotion: false,
      waitForId: "id:onboarding-wizard-daemon-status-card",
      file: "onboarding-daemon-light-normal.png",
    },
    {
      mode: "desktop_external_daemon",
      colorScheme: "dark" as const,
      reducedMotion: true,
      waitForId: "id:onboarding-wizard-daemon-attach-only-notice",
      file: "onboarding-daemon-external-dark-reduced.png",
    },
    {
      mode: "desktop_relay_step",
      colorScheme: "light" as const,
      reducedMotion: false,
      waitForId: "id:onboarding-wizard-step-relay",
      file: "onboarding-relay-light-normal.png",
    },
  ];

  for (const c of cases) {
    const app = await open("../onboarding/OnboardingFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 820,
      colorScheme: c.colorScheme,
      reducedMotion: c.reducedMotion,
      locale: "en-US",
      storage: {
        [ONBOARDING_FIXTURE_MODE_KEY]: c.mode,
        [ONBOARDING_FIXTURE_THEME_KEY]: c.colorScheme,
        [ONBOARDING_FIXTURE_REDUCED_KEY]: String(c.reducedMotion),
      },
    });

    await app.waitFor("id:onboarding-wizard-dialog");
    await app.waitFor(c.waitForId);
    await captureIfGraphical(app, c.file);
    expect(app.shows(c.waitForId)).toBe(true);
  }
});

test("Visual capture: Notifications Settings & ERR_ACCESS_DENIED PermissionGuidance", async () => {
  const cases = [
    {
      mode: "desktop_ok",
      colorScheme: "light" as const,
      reducedMotion: false,
      requestDenied: false,
      assertId: "id:notifications-settings-section-plugin-row-com.lyrel.ci",
      file: "notifications-settings-light-normal.png",
    },
    {
      mode: "desktop_denied",
      colorScheme: "light" as const,
      reducedMotion: false,
      requestDenied: true,
      assertId: "id:notifications-settings-section-permission-guidance",
      file: "notifications-denied-light-normal.png",
    },
    {
      mode: "desktop_denied",
      colorScheme: "dark" as const,
      reducedMotion: true,
      requestDenied: true,
      assertId: "id:notifications-settings-section-permission-guidance",
      file: "notifications-denied-dark-reduced.png",
    },
    {
      mode: "android_fcm_disabled_missing",
      colorScheme: "dark" as const,
      reducedMotion: true,
      requestDenied: false,
      assertId: "id:notifications-settings-section-fcm-disabled-notice",
      file: "notifications-fcm-disabled-dark-reduced.png",
    },
  ];

  for (const c of cases) {
    const app = await open("../notifications/NotificationsFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 860,
      colorScheme: c.colorScheme,
      reducedMotion: c.reducedMotion,
      locale: "en-US",
      storage: {
        [NOTIF_FIXTURE_MODE_KEY]: c.mode,
      },
    });

    await app.waitFor("id:notifications-settings-section");
    if (c.requestDenied) {
      await app.press("id:notifications-settings-section-request-permission-btn");
    }
    await app.waitFor(c.assertId);
    await captureIfGraphical(app, c.file);
    expect(app.shows(c.assertId)).toBe(true);
  }
});

test("Visual capture: Diagnostics Center disclosure & redacted export result", async () => {
  const variants = [
    {
      colorScheme: "light" as const,
      reducedMotion: false,
      file: "diagnostics-disclosure-export-light-normal.png",
    },
    {
      colorScheme: "dark" as const,
      reducedMotion: true,
      file: "diagnostics-disclosure-export-dark-reduced.png",
    },
  ];

  for (const v of variants) {
    const app = await open("./AboutDiagnosticsFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 1620,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
      storage: {
        [ABOUT_FIXTURE_MODE_KEY]: "desktop_release_update",
        [ABOUT_FIXTURE_THEME_KEY]: v.colorScheme,
        [ABOUT_FIXTURE_REDUCED_KEY]: String(v.reducedMotion),
      },
    });

    await app.waitFor("id:settings-about-section-diagnostics-disclosure");
    await app.press("id:settings-about-section-diagnostics-export-btn");
    await app.waitFor("id:settings-about-section-diagnostics-state-success");
    await app.press("id:settings-about-section-diagnostics-preview-toggle");
    await app.waitFor("id:settings-about-section-diagnostics-preview-json");
    await captureIfGraphical(app, v.file);
    expect(app.shows("id:settings-about-section-diagnostics-state-success")).toBe(true);
  }
});

test("Visual capture: About / Changelog / nsh/updater & sidecar parity mismatch", async () => {
  const cases = [
    {
      mode: "desktop_release_update",
      colorScheme: "light" as const,
      reducedMotion: false,
      file: "about-updater-ready-light-normal.png",
    },
    {
      mode: "desktop_sidecar_mismatch",
      colorScheme: "light" as const,
      reducedMotion: false,
      file: "about-updater-mismatch-light-normal.png",
    },
    {
      mode: "desktop_sidecar_mismatch",
      colorScheme: "dark" as const,
      reducedMotion: true,
      file: "about-updater-mismatch-dark-reduced.png",
    },
  ];

  for (const c of cases) {
    const app = await open("./AboutDiagnosticsFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 1400,
      colorScheme: c.colorScheme,
      reducedMotion: c.reducedMotion,
      locale: "en-US",
      storage: {
        [ABOUT_FIXTURE_MODE_KEY]: c.mode,
        [ABOUT_FIXTURE_THEME_KEY]: c.colorScheme,
        [ABOUT_FIXTURE_REDUCED_KEY]: String(c.reducedMotion),
      },
    });

    await app.waitFor("id:settings-about-section-version-card");
    await app.press("id:settings-about-section-check-updates-btn");
    await app.waitFor("id:settings-about-section-sidecar-card");
    await app.waitFor("id:settings-about-section-download-update-btn");
    await captureIfGraphical(app, c.file);
    expect(app.shows("id:settings-about-section-sidecar-card")).toBe(true);
    expect(app.shows("id:settings-about-section-changelog-0.1.0")).toBe(true);
  }
});
