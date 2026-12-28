import { expect, open, test } from "nsh/test";
import os from "os";
import process from "process";

function shotDir(): string {
  return process.env.LYREL_VISUAL_CAPTURE_DIR || ".nsh/slice8-screenshots";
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
    console.log(`[slice8-capture] saved ${fullPath} (${bytes.byteLength} bytes)`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    console.log(`[slice8-capture] error for ${fullPath}: ${msg}`);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    if (msg.includes("os error 3") || msg.includes("os error 2")) {
      // Directory not pre-created: capture in memory to verify rendering without failing.
      const bytes = await app.screenshot();
      console.log(`[slice8-capture] fallback in-memory ${fileName} (${bytes.byteLength} bytes)`);
      return bytes.byteLength > 0;
    }
    throw err;
  }
}

test("Visual capture: Plugins Directory & uninstalled detail view (sanitized Markdown + SvgIcon fallback)", async () => {
  const variants = [
    { colorScheme: "light" as const, reducedMotion: false, file: "plugins-directory-light-normal.png" },
    { colorScheme: "dark" as const, reducedMotion: true, file: "plugins-directory-dark-reduced.png" },
  ];

  for (const v of variants) {
    const app = await open("./ui/PluginsUiFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 860,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
    });

    await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
    await app.press("id:plugins-settings-tab-directory");
    await app.waitFor("id:plugins-settings-directory-card-uninstalled-widget");
    await app.press("id:plugins-settings-directory-inspect-btn-uninstalled-widget");
    await app.waitFor("id:plugins-settings-directory-detail");
    await app.waitFor("id:plugins-settings-directory-icon-fallback-notice");
    await captureIfGraphical(app, v.file);
    expect(app.shows("id:plugins-settings-directory-overview-md")).toBe(true);
    expect(app.shows("id:plugins-settings-directory-icon-fallback-notice")).toBe(true);
  }
});

test("Visual capture: Host Settings -> Plugins management surface (installed list, trust gate, declarative settings, registries)", async () => {
  const variants = [
    { colorScheme: "light" as const, reducedMotion: false, file: "plugins-settings-light-normal.png" },
    { colorScheme: "dark" as const, reducedMotion: true, file: "plugins-settings-dark-reduced.png" },
  ];

  for (const v of variants) {
    const app = await open("./ui/PluginsUiFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 1360,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
    });

    await app.waitFor("id:plugins-settings-plugin-row-hello-plugin");
    await app.waitFor("id:plugins-settings-registry-row-official");
    await app.press("id:plugins-settings-settings-btn-hello-plugin");
    await app.waitFor("id:plugins-settings-schema-form-hello-plugin");
    await captureIfGraphical(app, v.file);
    expect(app.shows("id:plugins-settings-schema-form-hello-plugin")).toBe(true);
    expect(app.shows("id:plugins-settings-registry-row-official")).toBe(true);
  }
});

test("Visual capture: Trusted-code confirmation AlertDialog (Light/Normal & Dark/Normal)", async () => {
  const variants = [
    { colorScheme: "light" as const, file: "plugins-trust-alert-light-normal.png" },
    { colorScheme: "dark" as const, file: "plugins-trust-alert-dark-normal.png" },
  ];

  for (const v of variants) {
    const app = await open("./ui/PluginsUiFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 820,
      colorScheme: v.colorScheme,
      reducedMotion: false,
      locale: "en-US",
    });

    await app.waitFor("id:plugins-settings-enabled-switch");
    let sawDialog = false;
    app.onDialog(async (dialog) => {
      sawDialog = true;
      await captureIfGraphical(app, v.file);
      return dialog.buttons[0] ?? null;
    });
    await app.press("id:plugins-settings-enabled-switch");
    expect(sawDialog).toBe(true);
    expect(app.texts("id:plugins-settings-trust-badge").join("")).toContain("Disabled");
  }
});

test("Visual capture: Two-phase Git update preview -> apply Dialog", async () => {
  const variants = [
    { colorScheme: "light" as const, reducedMotion: false, file: "plugins-git-update-light-normal.png" },
    { colorScheme: "dark" as const, reducedMotion: true, file: "plugins-git-update-dark-reduced.png" },
  ];

  for (const v of variants) {
    const app = await open("./ui/PluginsUiFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 820,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
    });

    await app.waitFor("id:plugins-settings-update-preview-btn");
    await app.press("id:plugins-settings-update-preview-btn");
    await app.waitFor("id:plugins-settings-update-dialog");
    await app.waitFor("id:plugins-settings-update-proposal-hello-plugin");
    await captureIfGraphical(app, v.file);
    expect(app.shows("id:plugins-settings-update-dialog")).toBe(true);
    await app.press("id:plugins-settings-update-cancel-btn");
    await app.waitUntil(() => !app.shows("id:plugins-settings-update-dialog"));
  }
});

test("Visual capture: Bounded redacted Plugin Logs viewer Dialog", async () => {
  const variants = [
    { colorScheme: "light" as const, reducedMotion: false, file: "plugins-logs-light-normal.png" },
    { colorScheme: "dark" as const, reducedMotion: true, file: "plugins-logs-dark-reduced.png" },
  ];

  for (const v of variants) {
    const app = await open("./ui/PluginsUiFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 820,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
    });

    await app.waitFor("id:plugins-settings-logs-btn-hello-plugin");
    await app.press("id:plugins-settings-logs-btn-hello-plugin");
    await app.waitFor("id:plugins-settings-logs-drawer-truncated");
    await captureIfGraphical(app, v.file);
    expect(app.texts("id:plugins-settings-logs-drawer-entry-0").join("")).toContain("[redacted]");
    await app.press("id:plugins-settings-logs-drawer-close-btn");
    await app.waitUntil(() => !app.shows("id:plugins-settings-logs-drawer-body"));
  }
});

test("Visual capture: Extension Panel with multi-Host Switcher & HtmlFrame sandbox view", async () => {
  const variants = [
    { colorScheme: "light" as const, reducedMotion: false, file: "plugins-panel-htmlframe-light-normal.png" },
    { colorScheme: "dark" as const, reducedMotion: true, file: "plugins-panel-htmlframe-dark-reduced.png" },
  ];

  for (const v of variants) {
    const app = await open("./PluginRuntimeFixture.tsx", {
      platform: "windows",
      width: 1280,
      height: 1420,
      colorScheme: v.colorScheme,
      reducedMotion: v.reducedMotion,
      locale: "en-US",
    });

    await app.waitFor("id:fixture-plugin-panel");
    await app.waitFor("id:plugin-example-html-frame");
    await app.waitFor("id:fixture-csp-frame");
    await captureIfGraphical(app, v.file);
    expect(app.shows("id:fixture-plugin-panel")).toBe(true);
    expect(app.shows("id:plugin-example-html-frame")).toBe(true);
  }
});
