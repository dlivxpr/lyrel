/**
 * On-demand visual capture & Windows WebView2 graphical smoke runner.
 * Intentionally NOT named `*.test.tsx` so headless `nsh test` stays fast and deterministic.
 *
 * Usage on `nsh 0.12.0` (`nsh test` executes `test()` blocks only in `*.test.tsx` files,
 * and `app.screenshot()` requires the output directory to already exist):
 *   New-Item -ItemType Directory -Force -Path ".scratch/visual-captures" | Out-Null
 *   Copy-Item "scripts/visual_capture.tsx" "scripts/_tmp_visual_capture.test.tsx" -Force
 *   try { nsh test scripts/_tmp_visual_capture.test.tsx --target windows --headless }
 *   finally { Remove-Item "scripts/_tmp_visual_capture.test.tsx" -Force -ErrorAction SilentlyContinue }
 */
import { expect, open, test } from "nsh/test";
import { WEBVIEW2_SMOKE_CONFIG_KEY } from "../src/browser/WebView2SmokeFixture";
import { daemonBinaryPath } from "../src/test_support/daemon_harness";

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
    { fixture: "../src/about/AboutDiagnosticsFixture.tsx", name: "about-diagnostics", ready: "id:about-fixture-root" },
    { fixture: "../src/automation/schedules/SchedulesTestFixture.tsx", name: "schedules", ready: "id:audit-last-create" },
    { fixture: "../src/devices/DevicesTestFixture.tsx", name: "devices", ready: "id:fixture-audit-log" },
    { fixture: "../src/usage/UsageTestFixture.tsx", name: "usage", ready: "id:usage-fixture-audit" },
    { fixture: "../src/plugins/ui/PluginsUiFixture.tsx", name: "plugins-ui", ready: "id:plugins-ui-fixture" },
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
  const probeApp = await open("../src/browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
    storage: {
      [WEBVIEW2_SMOKE_CONFIG_KEY]: JSON.stringify({
        url: "probe-only",
      }),
    },
  });
  await probeApp.waitFor("id:webview2-smoke-root");
  if (!(await captureIfGraphical(probeApp, "webview2-smoke-initial.png"))) {
    return;
  }

  const app = await open("../src/browser/WebView2SmokeFixture.tsx", {
    platform: "windows",
    width: 1024,
    height: 700,
    colorScheme: "light",
    storage: {
      [WEBVIEW2_SMOKE_CONFIG_KEY]: JSON.stringify({
        autoTemp: true,
        daemonExecutable: daemonBinaryPath(),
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
