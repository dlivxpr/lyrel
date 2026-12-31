import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";
import { BROWSER_FIXTURE_MODE_KEY } from "../browser/BrowserTestFixture";
import { WEBVIEW2_SMOKE_CONFIG_KEY } from "../browser/WebView2SmokeFixture";
import { SCHEDULES_FIXTURE_MODE_KEY } from "./schedules/SchedulesTestFixture";
import { SCRIPTS_FIXTURE_MODE_KEY } from "./scripts/ScriptsTestFixture";
import { WORKFLOWS_FIXTURE_MODE_KEY } from "./workflows/WorkflowsTestFixture";

function shotDir(): string {
  return process.env.LYREL_VISUAL_CAPTURE_DIR || ".nsh/slice6-screenshots";
}

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

function isolatedTempDir(prefix: string): string {
  const base = process.env.TEMP || process.env.TMPDIR || process.env.TMP || ".nsh";
  const suffix = `${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
  return `${base}${sep()}${prefix}-${suffix}`;
}

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  fileName: string,
): Promise<boolean> {
  const dir = shotDir();
  try {
    const bytes = await app.screenshot(`${dir}${sep()}${fileName}`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    if (msg.includes("os error 3") || msg.includes("os error 2")) {
      // Directory not pre-created: capture in memory to verify rendering without failing.
      const bytes = await app.screenshot();
      return bytes.byteLength > 0;
    }
    throw err;
  }
}

test("Visual capture: Browser Tab, Profile Popover, and Settings Browser Data (Light/Dark × Normal/Reduced)", async () => {
  const appLight = await open("../browser/BrowserTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 860,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "desktop" },
  });
  await appLight.waitFor("id:browser-profile-trigger");
  await appLight.press("id:browser-profile-trigger");
  await appLight.waitFor("id:browser-profile-popover-content");
  await captureIfGraphical(appLight, "browser-popover-light-normal.png");
  expect(appLight.shows("id:browser-profile-popover-content")).toBe(true);

  const appDark = await open("../browser/BrowserTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 860,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [BROWSER_FIXTURE_MODE_KEY]: "settings" },
  });
  await appDark.waitFor("id:browser-data-settings-section");
  await captureIfGraphical(appDark, "browser-settings-dark-reduced.png");
  expect(appDark.shows("id:browser-data-settings-section")).toBe(true);
});

test("Visual capture: Workspace Scripts/Services health pills, tunnel controls, and Sidebar alert (Light/Dark × Normal/Reduced)", async () => {
  const appLight = await open("./scripts/ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "default" },
  });
  await appLight.waitFor("id:scripts-services-section");
  await captureIfGraphical(appLight, "scripts-light-normal.png");
  expect(appLight.shows("id:scripts-services-section")).toBe(true);

  const appDark = await open("./scripts/ScriptsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SCRIPTS_FIXTURE_MODE_KEY]: "sidebar" },
  });
  await appDark.waitFor("id:fixture-mark-unhealthy");
  await appDark.press("id:fixture-mark-unhealthy");
  await captureIfGraphical(appDark, "scripts-sidebar-alert-dark-reduced.png");
  expect(appDark.shows("id:fixture-mark-unhealthy")).toBe(true);
});

test("Visual capture: Schedules surface and run log drawer (Light/Dark × Normal/Reduced)", async () => {
  const appLight = await open("./schedules/SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 880,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "default" },
  });
  await appLight.waitFor("id:schedules-page");
  await captureIfGraphical(appLight, "schedules-light-normal.png");

  const appDark = await open("./schedules/SchedulesTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 880,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SCHEDULES_FIXTURE_MODE_KEY]: "default" },
  });
  await appDark.waitFor("id:schedules-page");
  await appDark.waitFor("id:schedule-actions-a1b2c3d4");
  await appDark.press("id:schedule-actions-a1b2c3d4");
  await appDark.waitFor("id:schedule-logs-a1b2c3d4");
  await appDark.press("id:schedule-logs-a1b2c3d4");
  await appDark.waitFor("id:schedule-logs-sheet");
  await captureIfGraphical(appDark, "schedules-logs-dark-reduced.png");
  expect(appDark.shows("id:schedule-logs-sheet")).toBe(true);
});

test("Visual capture: Durable Workflows panel, live YAML validator, and Gate card (Light/Dark × Normal/Reduced)", async () => {
  const appLight = await open("./workflows/WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "default" },
  });
  await appLight.waitFor("id:workflows-fixture-root");
  await captureIfGraphical(appLight, "workflows-defs-light-normal.png");

  // Open Runs tab showing interactive human Gate approval card.
  await appLight.press("id:workflows-tab-runs");
  await appLight.waitFor("id:workflow-gate-card-gate_open_1");
  await captureIfGraphical(appLight, "workflows-gate-light-normal.png");
  expect(appLight.shows("id:workflow-gate-card-gate_open_1")).toBe(true);

  const appDark = await open("./workflows/WorkflowsTestFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 920,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [WORKFLOWS_FIXTURE_MODE_KEY]: "default" },
  });
  await appDark.waitFor("id:workflows-fixture-root");
  await appDark.press("id:workflows-tab-runs");
  await appDark.waitFor("id:workflow-gate-card-gate_open_1");
  await captureIfGraphical(appDark, "workflows-gate-dark-reduced.png");
  expect(appDark.shows("id:workflow-gate-card-gate_open_1")).toBe(true);
});

test("Windows WebView2 live smoke: multi-profile userDataFolder init, local /healthz load, and scheme block", async () => {
  const partitionA = isolatedTempDir("lyrel-s6-wv2-default");
  const partitionB = isolatedTempDir("lyrel-s6-wv2-staging");

  // First probe whether we are running on a real graphical target WITHOUT spawning a daemon.
  // In headless `nsh test`, returning early avoids starting an orphan background daemon.
  const probeApp = await open("../browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [WEBVIEW2_SMOKE_CONFIG_KEY]: JSON.stringify({
        url: "probe-only",
        partitionA,
        partitionB,
      }),
    },
  });
  await probeApp.waitFor("id:webview2-smoke-root");
  const isGraphical = await captureIfGraphical(probeApp, "webview2-smoke-initial.png");
  if (!isGraphical) {
    return;
  }

  const daemonHome = isolatedTempDir("lyrel-s6-wv2-daemon");
  const app = await open("../browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: {
      [WEBVIEW2_SMOKE_CONFIG_KEY]: JSON.stringify({
        daemonHome,
        daemonExecutable: daemonBinaryPath(),
        partitionA,
        partitionB,
      }),
    },
  });

  try {
    await app.waitFor("id:webview2-smoke-root");
    // Only graphical `nsh test --target windows` instantiates `#[native_components(windows)]`.
    await app.waitUntil(
      () =>
        app.texts("id:wv2-ready-profiles").some((t) => t.includes("default")) ||
        app.count("id:wv2-error") > 0,
      { timeout: 20_000 },
    );
    await captureIfGraphical(app, "webview2-smoke-default-ready.png");

    if (app.count("id:wv2-error") === 0) {
      await app.waitUntil(
        () =>
          app
            .texts("id:wv2-nav-status")
            .some((t) => t.includes("navOk:") && !t.includes("navOk:0")),
        { timeout: 15_000 },
      );
      await captureIfGraphical(app, "webview2-smoke-default-loaded.png");

      // Trigger disallowed javascript: URL scheme blocking check.
      await app.press("id:wv2-try-js-scheme-btn");
      await app.waitUntil(
        () =>
          app
            .texts("id:wv2-blocked")
            .some((t) => t.includes("javascript:alert(1)")),
        { timeout: 5_000 },
      );
      await captureIfGraphical(app, "webview2-smoke-blocked-scheme.png");

      // Switch to isolated staging profile partition and verify /healthz loads there too.
      await app.press("id:wv2-switch-staging-btn");
      await app.waitUntil(
        () =>
          (app.texts("id:wv2-ready-profiles").some((t) => t.includes("staging")) &&
            app.texts("id:wv2-nav-status").some((t) => t.includes("navOk:2"))) ||
          app.count("id:wv2-error") > 0,
        { timeout: 20_000 },
      );
      await captureIfGraphical(app, "webview2-smoke-staging-ready.png");
    }
    expect(app.texts("id:wv2-error")).toEqual([]);
    expect(
      app.texts("id:wv2-ready-profiles").some((t) => t.includes("default")),
    ).toBe(true);
    expect(
      app.texts("id:wv2-ready-profiles").some((t) => t.includes("staging")),
    ).toBe(true);
    expect(
      app.texts("id:wv2-nav-status").some((t) => t.includes("navOk:2")),
    ).toBe(true);
  } finally {
    try {
      await app.press("id:wv2-stop-daemon-btn");
    } catch {
      // Best-effort cleanup if app already closed.
    }
  }
});
