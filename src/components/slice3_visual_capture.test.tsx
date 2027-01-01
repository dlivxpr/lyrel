import { expect, open, test } from "nsh/test";
import os from "os";
import {
  SLICE3_VISUAL_FIXTURE_KEY,
  type Slice3VisualFixtureConfig,
} from "./Slice3VisualFixture";

const SHOT_DIR =
  "C:\\Users\\dlivx\\.gemini\\antigravity\\brain\\e3ee5d9a-f920-4421-b4fa-5bcd8904d0cf\\scratch\\slice3-shots";

function sep(): string {
  return os.platform() === "windows" ? "\\" : "/";
}

function daemonBinaryPath(): string {
  return os.platform() === "windows"
    ? "target/debug/lyrel-daemon.exe"
    : "target/debug/lyrel-daemon";
}

async function captureIfGraphical(
  app: Awaited<ReturnType<typeof open>>,
  fileName: string,
): Promise<boolean> {
  try {
    const bytes = await app.screenshot(`${SHOT_DIR}${sep()}${fileName}`);
    return bytes.byteLength > 0;
  } catch (err) {
    const msg = String(err);
    if (msg.includes("needs a real platform")) {
      return false;
    }
    throw err;
  }
}

test("Visual capture: Explorer sidebar (light normal & dark normal)", async () => {
  const cfg: Slice3VisualFixtureConfig = {
    mode: "explorer",
    workspaceId: "ws-vis-explorer",
    daemonExecutable: daemonBinaryPath(),
  };
  const app = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfg) },
  });

  try {
    await app.waitFor("id:visual-explorer-files-files-tree", { timeout: 15_000 });
    await app.waitFor("id:visual-explorer-changes-changes-tree", { timeout: 15_000 });
    await app.waitFor("id:visual-explorer-changes-change-row-staged-src/index.ts", { timeout: 15_000 });
    await app.waitFor("id:visual-explorer-changes-change-row-unstaged-src/watcher.ts", { timeout: 15_000 });
    await captureIfGraphical(app, "explorer-light-normal.png");

    await app.setColorScheme("dark");
    await app.waitFor("id:visual-explorer-files-files-tree");
    await captureIfGraphical(app, "explorer-dark-normal.png");
    expect(app.shows("id:visual-explorer-changes-changes-tree")).toBe(true);
  } finally {
    try {
      await app.press("id:fixture-stop-daemon-btn");
      await app.waitFor("id:fixture-daemon-stopped", { timeout: 5_000 });
    } catch {
      // Best-effort cleanup.
    }
  }
});

test("Visual capture: DiffView with hunk fold & inline review editor (light normal & dark reduced)", async () => {
  const cfgLight: Slice3VisualFixtureConfig = {
    mode: "diff",
    workspaceId: "ws-diff-light",
    reducedMotion: false,
  };
  const appLight = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgLight) },
  });
  await appLight.waitFor("id:diff-review-view");
  await appLight.press("id:diff-add-comment-btn");
  await appLight.waitFor("id:review-add-editor");
  await appLight.type("id:review-add-input", "Guard against empty root before resolving config.");
  await captureIfGraphical(appLight, "diff-light-normal.png");
  expect(appLight.shows("id:review-add-editor")).toBe(true);

  const cfgDark: Slice3VisualFixtureConfig = {
    mode: "diff",
    workspaceId: "ws-diff-dark",
    reducedMotion: true,
  };
  const appDark = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgDark) },
  });
  await appDark.waitFor("id:diff-review-view");
  await appDark.press("id:diff-add-comment-btn");
  await appDark.waitFor("id:review-add-editor");
  await appDark.type("id:review-add-input", "Guard against empty root before resolving config.");
  await captureIfGraphical(appDark, "diff-dark-reduced.png");
  expect(appDark.shows("id:review-add-editor")).toBe(true);
});

test("Visual capture: Editor Stale-write conflict banner (light normal & dark reduced)", async () => {
  const cfgLight: Slice3VisualFixtureConfig = {
    mode: "editor",
    workspaceId: "ws-editor-light",
    initialFiles: ["main.ts", "notes.txt"],
    reducedMotion: false,
    daemonExecutable: daemonBinaryPath(),
  };
  const appLight = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgLight) },
  });

  try {
    await appLight.waitFor("id:editor-code-view", { timeout: 15_000 });
    await appLight.waitUntil(
      () =>
        appLight.shows("id:editor-tab-main.ts") &&
        appLight.texts().some((line) => line.includes("DaemonConfig")),
      { timeout: 15_000 },
    );
    await appLight.clear("id:editor-code-view");
    await appLight.type(
      "id:editor-code-view",
      "export function createBanner(): string {\n  return 'local-unsaved-draft';\n}\n",
    );
    await appLight.waitUntil(() => appLight.shows("id:editor-tab-dirty-main.ts"), {
      timeout: 10_000,
    });
    await appLight.press("id:fixture-trigger-stale-btn");
    await appLight.waitFor("id:editor-stale-conflict-banner", { timeout: 10_000 });
    await captureIfGraphical(appLight, "editor-stale-light-normal.png");
    expect(appLight.shows("id:editor-stale-conflict-banner")).toBe(true);
  } finally {
    try {
      await appLight.press("id:fixture-stop-daemon-btn");
      await appLight.waitFor("id:fixture-daemon-stopped", { timeout: 5_000 });
    } catch {
      // Best-effort cleanup.
    }
  }

  const cfgDark: Slice3VisualFixtureConfig = {
    mode: "editor",
    workspaceId: "ws-editor-dark",
    initialFiles: ["main.ts", "notes.txt"],
    reducedMotion: true,
    daemonExecutable: daemonBinaryPath(),
  };
  const appDark = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgDark) },
  });
  try {
    await appDark.waitFor("id:editor-code-view", { timeout: 15_000 });
    await appDark.waitUntil(
      () =>
        appDark.shows("id:editor-tab-main.ts") &&
        appDark.texts().some((line) => line.includes("DaemonConfig")),
      { timeout: 15_000 },
    );
    await appDark.clear("id:editor-code-view");
    await appDark.type(
      "id:editor-code-view",
      "export function createBanner(): string {\n  return 'local-unsaved-draft-dark';\n}\n",
    );
    await appDark.waitUntil(() => appDark.shows("id:editor-tab-dirty-main.ts"), {
      timeout: 10_000,
    });
    await appDark.press("id:fixture-trigger-stale-btn");
    await appDark.waitFor("id:editor-stale-conflict-banner", { timeout: 10_000 });
    await captureIfGraphical(appDark, "editor-stale-dark-reduced.png");
    expect(appDark.shows("id:editor-stale-conflict-banner")).toBe(true);
  } finally {
    try {
      await appDark.press("id:fixture-stop-daemon-btn");
      await appDark.waitFor("id:fixture-daemon-stopped", { timeout: 5_000 });
    } catch {
      // Best-effort cleanup.
    }
  }
});

test("Visual capture: Forge PR/MR panel with CI check disclosure expanded (light normal & dark reduced)", async () => {
  const cfgLight: Slice3VisualFixtureConfig = {
    mode: "forge",
    workspaceId: "ws-forge-light",
    reducedMotion: false,
  };
  const appLight = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    reducedMotion: false,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgLight) },
  });
  await appLight.waitFor("id:forge-summary-card");
  await appLight.press("id:forge-check-toggle-101");
  await appLight.waitFor("Manual visual sign-off required");
  await captureIfGraphical(appLight, "forge-light-normal.png");
  expect(appLight.shows("id:forge-summary-card")).toBe(true);

  const cfgDark: Slice3VisualFixtureConfig = {
    mode: "forge",
    workspaceId: "ws-forge-dark",
    reducedMotion: true,
  };
  const appDark = await open("./Slice3VisualFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
    locale: "en-US",
    storage: { [SLICE3_VISUAL_FIXTURE_KEY]: JSON.stringify(cfgDark) },
  });
  await appDark.waitFor("id:forge-summary-card");
  await appDark.press("id:forge-check-toggle-101");
  await appDark.waitFor("Manual visual sign-off required");
  await captureIfGraphical(appDark, "forge-dark-reduced.png");
  expect(appDark.shows("id:forge-summary-card")).toBe(true);
});
