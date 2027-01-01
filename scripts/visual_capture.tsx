/**
 * On-demand visual capture & Windows WebView2 graphical smoke runner.
 * Intentionally NOT named `*.test.tsx` so headless `nsh test` stays fast and deterministic.
 *
 * Usage:
 *   nsh test scripts/visual_capture.tsx --target windows
 */
import { expect, open, test } from "nsh/test";
import { daemonBinaryPath, makeIsolatedTempDir } from "../src/test_support/daemon_harness";

const WEBVIEW2_SMOKE_CONFIG_KEY = "lyrel.test.webview2.smoke.config";

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  name: string,
): Promise<boolean> {
  try {
    await app.screenshot(`.scratch/visual-captures/${name}`);
    return true;
  } catch {
    return false;
  }
}

test("On-demand visual capture across core surfaces", async () => {
  const scenes: Array<{
    fixture: string;
    name: string;
    width?: number;
    height?: number;
    ready: string;
  }> = [
    { fixture: "../src/about/AboutDiagnosticsFixture.tsx", name: "about-diagnostics", ready: "id:about-section" },
    { fixture: "../src/automation/schedules/SchedulesTestFixture.tsx", name: "schedules", ready: "id:schedules-section" },
    { fixture: "../src/devices/DevicesTestFixture.tsx", name: "devices", ready: "id:devices-section" },
    { fixture: "../src/usage/UsageTestFixture.tsx", name: "usage", ready: "id:usage-section" },
    { fixture: "../src/plugins/ui/PluginsUiFixture.tsx", name: "plugins-ui", ready: "id:plugins-ui-root" },
  ];

  for (const scene of scenes) {
    for (const colorScheme of ["light", "dark"] as const) {
      const app = await open(scene.fixture, {
        platform: "windows",
        width: scene.width ?? 1280,
        height: scene.height ?? 800,
        colorScheme,
        reducedMotion: colorScheme === "dark",
        locale: "en-US",
      });
      await app.waitFor(scene.ready);
      const ok = await captureIfGraphical(app, `${scene.name}-${colorScheme}.png`);
      if (!ok) return;
    }
  }
});

test("Windows WebView2 live smoke: multi-profile init, /healthz load, and scheme block", async () => {
  const partitionA = makeIsolatedTempDir("lyrel-wv2-default-");
  const partitionB = makeIsolatedTempDir("lyrel-wv2-staging-");
  const probeApp = await open("../src/browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
    storage: {
      [WEBVIEW2_SMOKE_CONFIG_KEY]: JSON.stringify({
        url: "probe-only",
        partitionA,
        partitionB,
      }),
    },
  });
  await probeApp.waitFor("id:webview2-smoke-root");
  if (!(await captureIfGraphical(probeApp, "webview2-smoke-initial.png"))) {
    return;
  }

  const daemonHome = makeIsolatedTempDir("lyrel-wv2-daemon-");
  const app = await open("../src/browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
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
    await app.waitUntil(
      () =>
        app.texts("id:wv2-ready-profiles").some((t) => t.includes("default")) ||
        app.count("id:wv2-error") > 0,
      { timeout: 20_000 },
    );
    if (app.count("id:wv2-error") === 0) {
      await app.waitUntil(
        () =>
          app
            .texts("id:wv2-nav-status")
            .some((t) => t.includes("navOk:") && !t.includes("navOk:0")),
        { timeout: 15_000 },
      );
      await app.press("id:wv2-try-js-scheme-btn");
      await app.waitUntil(
        () => app.texts("id:wv2-blocked").some((t) => t.includes("javascript:alert(1)")),
        { timeout: 5_000 },
      );
      await app.press("id:wv2-switch-staging-btn");
      await app.waitUntil(
        () =>
          (app.texts("id:wv2-ready-profiles").some((t) => t.includes("staging")) &&
            app.texts("id:wv2-nav-status").some((t) => t.includes("navOk:2"))) ||
          app.count("id:wv2-error") > 0,
        { timeout: 20_000 },
      );
    }
    expect(app.texts("id:wv2-error")).toEqual([]);
    expect(app.texts("id:wv2-ready-profiles").some((t) => t.includes("default"))).toBe(true);
    expect(app.texts("id:wv2-ready-profiles").some((t) => t.includes("staging"))).toBe(true);
    expect(app.texts("id:wv2-nav-status").some((t) => t.includes("navOk:2"))).toBe(true);
  } finally {
    await app.press("id:wv2-stop-daemon-btn").catch(() => {});
  }
});
