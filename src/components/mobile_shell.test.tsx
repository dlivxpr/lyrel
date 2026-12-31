import { expect, open, test } from "nsh/test";
import type { LayoutTreeNode } from "nsh/test";

function findNodeByType(nodes: readonly LayoutTreeNode[], type: string): LayoutTreeNode | null {
  for (const node of nodes) {
    if (node.type === type) return node;
    const hit = findNodeByType(node.children, type);
    if (hit) return hit;
  }
  return null;
}

test("iOS tablet (1024x768) renders native SplitView with sidebar/content/detail columns and >= 44pt targets", async () => {
  const app = await open("../../App.tsx", {
    platform: "ios",
    width: 1024,
    height: 768,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:mobile-shell-tablet");
  await app.waitFor("id:mobile-split-view");
  await app.waitFor("id:mobile-split-sidebar-stack");
  await app.waitFor("id:mobile-split-content-stack");
  await app.waitFor("id:mobile-split-detail-stack");
  await app.waitFor("id:mobile-split-info-panel");

  // Desktop DockArea must NOT be rendered on tablet.
  expect(app.shows("id:workspace-dock-area")).toBe(false);

  // Touch target floor >= 44x44pt on iOS.
  for (const id of [
    "mobile-ws-open-sheet-btn",
    "mobile-ws-open-sheet-tab-btn",
    "mobile-open-subagent-sheet-tab-btn",
  ]) {
    const box = app.layout(`id:${id}`);
    expect(box).not.toBeNull();
    expect(box!.height).toBeGreaterThanOrEqual(44);
    expect(box!.width).toBeGreaterThanOrEqual(44);
  }
});

test("Android tablet (1024x768) lays out SplitView columns side-by-side and opens transient Sheet tab from detail column", async () => {
  const app = await open("../../App.tsx", {
    platform: "android",
    width: 1024,
    height: 768,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:mobile-shell-tablet");
  await app.waitFor("id:mobile-split-view");

  const s1 = app.layout("id:mobile-split-sidebar-stack");
  const s2 = app.layout("id:mobile-split-content-stack");
  const s3 = app.layout("id:mobile-split-detail-stack");
  expect(s1 && s2 && s3).toBeTruthy();
  expect(s2!.x).toBeGreaterThan(s1!.x);
  expect(s3!.x).toBeGreaterThan(s2!.x);

  // Persistent Tabs baseline before pushing transient Sheet tab.
  expect(app.shows("text:Persistent Tabs: 4")).toBe(true);

  // Push transient Sheet tab from tablet detail column without polluting persistent tabs.
  await app.press("id:mobile-open-subagent-sheet-tab-btn");
  await app.waitFor("id:mobile-sheet-content-subagent-preview");
  await app.waitFor("id:mobile-sheet-tab-badge-subagent-preview");
  expect(app.shows("text:Transient Sheet tabs: 1")).toBe(true);
  expect(app.shows("text:Persistent Tabs: 4")).toBe(true);

  // Close transient Sheet tab.
  await app.press("id:mobile-sheet-close-subagent-preview");
  await app.waitUntil(() => !app.shows("id:mobile-sheet-content-subagent-preview"));
  expect(app.shows("text:Transient Sheet tabs: 0")).toBe(true);
});

test("iOS phone (390x844) supports 3-panel switching, InputAccessoryView, global Sheet stack & transient Sheet tab isolation", async () => {
  const app = await open("../../App.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:mobile-shell-phone");
  await app.waitFor("id:mobile-swipe-viewport");
  await app.waitFor("id:mobile-header-info-btn");
  await app.waitFor("id:mobile-ws-open-sheet-btn");
  expect(app.shows("id:mobile-panel-switcher")).toBe(false);

  // Verify iOS InputAccessoryView node exists in layout tree with >= 44x44pt buttons.
  const accessoryNode = findNodeByType(app.layoutTree(), "inputAccessory");
  expect(accessoryNode).not.toBeNull();
  for (const id of ["mobile-accessory-at-btn", "mobile-accessory-slash-btn", "mobile-accessory-done-btn"]) {
    const box = app.layout(`id:${id}`);
    expect(box).not.toBeNull();
    expect(box!.height).toBeGreaterThanOrEqual(44);
    expect(box!.width).toBeGreaterThanOrEqual(44);
  }

  // Touch targets >= 44x44pt on iOS.
  for (const id of [
    "mobile-header-sidebar-btn",
    "mobile-header-info-btn",
    "mobile-ws-open-sheet-btn",
    "mobile-ws-open-sheet-tab-btn",
  ]) {
    const box = app.layout(`id:${id}`);
    expect(box).not.toBeNull();
    expect(box!.height).toBeGreaterThanOrEqual(44);
    expect(box!.width).toBeGreaterThanOrEqual(44);
  }

  // Accessible names present on header and switcher controls.
  expect(app.accessibility("id:mobile-header-sidebar-btn")?.name).toBe("Open Sidebar panel");
  expect(app.accessibility("id:mobile-header-settings-btn")?.name).toBe("Settings");

  // Switch panels via accessible switcher buttons: workspace -> sidebar -> info.
  await app.press("id:mobile-header-sidebar-btn");
  await app.waitFor("id:sidebar-panel");

  await app.press("id:mobile-header-info-btn");
  await app.waitFor("id:mobile-info-persistent-tabs-count");

  // Verify body text >= 16pt on mobile.
  const bodyStyle = app.spanStyle("text:Persistent Tabs: 4");
  expect(bodyStyle.fontSize).toBeGreaterThanOrEqual(16);

  // Baseline: 4 persistent tabs, 0 sheets.
  expect(app.shows("text:Persistent Tabs: 4")).toBe(true);
  expect(app.shows("text:Active Sheets: 0")).toBe(true);

  // Open regular Sheet, then stack a transient Sheet tab on top.
  await app.press("id:mobile-open-details-sheet-btn");
  await app.waitFor("id:mobile-sheet-content-details");
  expect(app.shows("text:Stack depth: 1")).toBe(true);

  // Pop regular Sheet via Escape, then test transient Sheet tab directly + nested push.
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:mobile-sheet-content-details"));

  await app.press("id:mobile-open-subagent-sheet-tab-btn");
  await app.waitFor("id:mobile-sheet-content-subagent-preview");
  await app.waitFor("id:mobile-sheet-tab-badge-subagent-preview");
  await app.waitFor("id:mobile-sheet-transient-hint-subagent-preview");
  expect(app.shows("text:Transient Sheet tabs: 1")).toBe(true);
  expect(app.shows("text:Persistent Tabs: 4")).toBe(true);

  // Push nested regular Sheet on top of the Sheet tab.
  await app.press("id:mobile-sheet-push-nested-subagent-preview");
  await app.waitFor("text:Stack depth: 2");

  // Escape pops nested regular Sheet first, leaving transient Sheet tab visible.
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("text:Stack depth: 2"));
  await app.waitFor("id:mobile-sheet-content-subagent-preview");

  // Next Escape pops the transient Sheet tab.
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:mobile-sheet-content-subagent-preview"));

  // Verify panel switching under reducedMotion + fontScale 1.5 without clipping.
  const reducedApp = await open("../../App.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    reducedMotion: true,
    fontScale: 1.5,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });
  await reducedApp.waitFor("id:mobile-shell-phone");
  await reducedApp.press("id:mobile-header-info-btn");
  await reducedApp.waitFor("id:mobile-info-persistent-tabs-count");

  const tabBox = reducedApp.layout("id:mobile-header-info-btn");
  expect(tabBox).not.toBeNull();
  expect(tabBox!.height).toBeGreaterThanOrEqual(44);
  const scaledRow = reducedApp.layout("id:mobile-info-persistent-tabs-count");
  expect(scaledRow).not.toBeNull();
  expect(scaledRow!.clipped).toBe(false);
});

test("Android phone (412x915) enforces >= 48dp touch targets, omits InputAccessoryView, and pops BackHandler strictly: Sheet -> center -> nav stack", async () => {
  const app = await open("../../App.tsx", {
    platform: "android",
    width: 412,
    height: 915,
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
  });

  await app.waitFor("id:mobile-shell-phone");
  await app.waitFor("id:mobile-header-info-btn");
  await app.waitFor("id:mobile-ws-open-sheet-btn");
  expect(app.shows("id:mobile-panel-switcher")).toBe(false);

  // InputAccessoryView is iOS-only and must NOT render on Android.
  const accessoryNode = findNodeByType(app.layoutTree(), "inputAccessory");
  expect(accessoryNode).toBeNull();

  // Android minimum touch target >= 48x48dp.
  for (const id of [
    "mobile-header-search-btn",
    "mobile-header-settings-btn",
    "mobile-header-sidebar-btn",
    "mobile-header-info-btn",
    "mobile-ws-open-sheet-btn",
    "mobile-ws-open-sheet-tab-btn",
  ]) {
    const box = app.layout(`id:${id}`);
    expect(box).not.toBeNull();
    expect(box!.height).toBeGreaterThanOrEqual(48);
    expect(box!.width).toBeGreaterThanOrEqual(48);
  }

  // Accessibility labels verified on Android controls.
  expect(app.accessibility("id:mobile-header-settings-btn")?.name).toBe("Settings");
  expect(app.accessibility("id:mobile-header-info-btn")?.name).toBe("Open Info panel");

  // Build exact 3-layer Android back stack:
  // Layer 3 (nav stack): Home -> Settings
  await app.press("id:mobile-header-settings-btn");
  await app.waitFor("id:settings-page");

  // Layer 2 (panel): Workspace -> Info
  await app.press("id:mobile-header-info-btn");
  await app.waitFor("id:mobile-info-persistent-tabs-count");

  // Verify body text >= 16pt on Android mobile.
  const bodyStyle = app.spanStyle("text:Persistent Tabs: 4");
  expect(bodyStyle.fontSize).toBeGreaterThanOrEqual(16);

  // Layer 1 (Sheet): Push transient Subagent Sheet tab
  await app.press("id:mobile-open-subagent-sheet-tab-btn");
  await app.waitFor("id:mobile-sheet-content-subagent-preview");
  expect(app.shows("text:Persistent Tabs: 4")).toBe(true);
  expect(app.shows("text:Transient Sheet tabs: 1")).toBe(true);

  // Back #1: pops top Sheet ONLY (still on Info panel!).
  await app.back();
  await app.waitUntil(() => !app.shows("id:mobile-sheet-content-subagent-preview"));
  await app.waitFor("id:mobile-info-persistent-tabs-count");
  expect(app.shows("text:Active Sheets: 0")).toBe(true);

  // Back #2: returns to Center workspace panel (still on Settings route!).
  await app.back();
  await app.waitFor("id:settings-page");

  // Back #3: pops navigation stack back to Home workspace view.
  await app.back();
  await app.waitUntil(() => !app.shows("id:settings-page"));
  await app.waitFor("id:mobile-workspace-scroll");
});

test("iPad registers application menu without Dock menu, while iPhone skips both", async () => {
  const ipadAppMenus: unknown[] = [];
  const ipadDockMenus: unknown[] = [];
  const ipad = await open("../../App.tsx", {
    platform: "ios",
    width: 1024,
    height: 768,
    locale: "en-US",
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
    modules: {
      nsh: {
        "platform.idiom": "pad",
      },
      "nsh/desktop": {
        "Menu.setApplicationMenu": (items: unknown) => {
          ipadAppMenus.push(items);
        },
        "Menu.setDockMenu": (items: unknown) => {
          ipadDockMenus.push(items);
        },
      },
    },
  });
  await ipad.waitFor("id:mobile-shell-tablet");
  await ipad.waitUntil(() => ipadAppMenus.length >= 1);
  expect(ipadDockMenus.length).toBe(0);
  ipad.dispose();

  const iphoneAppMenus: unknown[] = [];
  const iphone = await open("../../App.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    locale: "en-US",
    storage: {
      "lyrel.onboarding.state.v1": JSON.stringify({
        status: "skipped",
        currentStep: 0,
        updatedAtMs: 0,
      }),
    },
    modules: {
      "nsh/desktop": {
        "Menu.setApplicationMenu": (items: unknown) => {
          iphoneAppMenus.push(items);
        },
      },
    },
  });
  await iphone.waitFor("id:mobile-shell-phone");
  expect(iphoneAppMenus.length).toBe(0);
  iphone.dispose();
});
