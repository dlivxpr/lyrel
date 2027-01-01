import { expect, open, test } from "nsh/test";

test("Overlays desktop light suite: Tabs, Menu/Submenu/ContextMenu, Popover/HoverCard/Tooltip, Dialog/AlertDialog/Sheet, Collapsible/Accordion, Command, AdaptiveModalSheet", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  // Tabs.
  await app.waitFor("Tab: overview");
  expect(app.accessibility("id:tab-overview")?.selected).toBe(true);
  await app.press("id:tab-changes");
  await app.waitFor("Tab: changes");
  expect(app.accessibility("id:tab-changes")?.selected).toBe(true);
  await expect(app.press("id:tab-disabled")).rejects.toMatchObject({ code: "ERR_NSH_TEST_DISABLED" });
  await app.keyboard.press("tab");
  await app.keyboard.press("right");
  await app.waitFor("Tab: checks");
  await app.keyboard.press("home");
  await app.waitFor("Tab: overview");
  await app.keyboard.press("end");
  await app.waitFor("Tab: checks");

  // Menu, Submenu, ContextMenu & headers.
  await app.waitFor("Menu: none | Pinned: false");
  await app.press("id:menu-trigger");
  await app.waitFor("id:menu-header");
  expect(app.texts()).toContain("Workspace Actions");
  await app.waitFor("id:menu-item-delete");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:menu-item-delete"));
  await app.press("id:menu-trigger");
  await app.waitFor("id:menu-item-pin");
  await app.press("id:menu-item-pin");
  await app.waitFor("Menu: toggle-pin | Pinned: true");
  await app.press("More options");
  await app.waitFor("id:submenu-item-duplicate");
  await app.press("id:submenu-item-duplicate");
  await app.waitFor("Menu: duplicate | Pinned: true");
  await app.rightClick("id:context-trigger");
  await app.waitFor("id:context-menu-header");
  expect(app.texts()).toContain("Item Actions");
  await app.waitFor("id:context-item-copy");
  await app.press("id:context-item-copy");
  await app.waitFor("Menu: context-copy | Pinned: true");

  // Popover, HoverCard, Tooltip.
  await app.press("id:popover-trigger");
  await app.waitFor("id:popover-body");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:popover-body"));
  await app.waitUntil(() => app.texts().some((t) => t.includes("close:cancel")));
  await app.hover("id:hovercard-trigger");
  await app.waitFor("id:hovercard-body");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:hovercard-body"));
  await app.press("id:tooltip-toggle");
  await app.waitFor("Helpful Tooltip");
  await app.press("id:tooltip-toggle");
  await app.waitUntil(() => !app.shows("text:Helpful Tooltip"));

  // Dialog, AlertDialog, Sheet.
  await app.press("id:dialog-trigger");
  await app.waitFor("id:dialog-close-btn");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:dialog-close-btn"));
  await app.waitUntil(() => app.texts().some((t) => t.includes("close:cancel")));
  app.onDialog(() => "Delete");
  await app.press("id:alert-trigger");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Alert: delete")));
  expect(app.dialogs()[0]).toMatchObject({ title: "Delete worktree?" });
  app.onDialog(() => "Cancel");
  await app.press("id:alert-trigger");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Alert: cancel")));
  await app.press("id:sheet-trigger");
  await app.waitFor("id:sheet-close-btn");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:sheet-close-btn"));

  // AdaptiveModalSheet.
  await app.press("id:adaptive-trigger");
  await app.waitFor("Step 1 body content");
  expect(app.layout("id:adaptive-demo-body")?.height).toBeGreaterThan(40);
  expect(app.layout("id:adaptive-demo-scroll")?.height).toBeGreaterThan(40);
  expect(app.shows("id:adaptive-back-btn")).toBe(false);
  expect(app.shows("id:adaptive-footer-save")).toBe(false);
  await app.press("id:adaptive-next-btn");
  await app.waitFor("Step 2 body content");
  expect(app.texts()).toContain("Step 2: Configure");
  expect(app.texts()).toContain("Review details");
  expect(app.shows("id:adaptive-step-badge")).toBe(true);
  expect(app.shows("id:adaptive-back-btn")).toBe(true);
  expect(app.shows("id:adaptive-footer-save")).toBe(true);
  await app.press("id:adaptive-back-btn");
  await app.waitFor("Step 1 body content");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:adaptive-demo-body"));

  // Collapsible & Accordion.
  await app.scroll("id:overlays-scroll", 400);
  expect(app.accessibility("id:collapsible-trigger")?.expanded).toBe(false);
  await app.press("id:collapsible-trigger");
  await app.waitFor("Hidden details revealed.");
  expect(app.accessibility("id:collapsible-trigger")?.expanded).toBe(true);
  await app.press("id:collapsible-trigger");
  await app.waitUntil(() => app.accessibility("id:collapsible-trigger")?.expanded === false);
  expect(app.accessibility("id:acc-trigger-first")?.expanded).toBe(true);
  expect(app.accessibility("id:acc-trigger-second")?.expanded).toBe(false);
  await app.press("id:acc-trigger-second");
  await app.waitFor("Second body content");
  expect(app.accessibility("id:acc-trigger-second")?.expanded).toBe(true);
  expect(app.accessibility("id:acc-trigger-first")?.expanded).toBe(false);

  // Command & Dialog palette.
  await app.waitFor("Command: none | Query:  | Cancels: 0");
  await app.type("label:Filter commands", "term");
  await app.waitFor("Open Terminal");
  await app.press("Open Terminal");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Command: open-terminal")));
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Query:  |")));
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Cancels: 1")));
  await app.press("id:palette-trigger");
  await app.waitFor("id:command-palette");
  await app.press("id:command-palette >> text:New Session");
  await app.waitUntil(() => !app.shows("id:command-palette"));
  await app.waitUntil(() => app.texts().some((t) => t.includes("Command: palette:new-session")));
});

test("Overlays mobile iOS dark & reducedMotion suite", async () => {
  const mobile = await open("./OverlaysFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
    reducedMotion: true,
  });

  await mobile.press("id:menu-trigger");
  await mobile.waitFor("id:menu-header");
  expect(mobile.texts()).toContain("Workspace Actions");
  await mobile.waitFor("More options");
  await mobile.press("More options");
  await mobile.waitFor("Back to menu");
  await mobile.press("Back to menu");
  await mobile.waitFor("id:menu-item-new");
  await mobile.press("id:menu-item-new");
  await mobile.waitFor("Menu: new-session | Pinned: false");

  await mobile.longPress("id:context-trigger");
  await mobile.waitFor("id:context-menu-header");
  expect(mobile.texts()).toContain("Item Actions");
  await mobile.press("id:context-item-copy");
  await mobile.waitFor("Menu: context-copy | Pinned: false");

  await mobile.press("id:hovercard-trigger");
  await mobile.waitFor("id:hovercard-body");
  await mobile.press("id:hovercard-trigger");
  await mobile.waitUntil(() => !mobile.shows("id:hovercard-body"));

  await mobile.press("id:adaptive-trigger");
  await mobile.waitFor("Step 1 body content");
  expect(mobile.layout("id:adaptive-demo-scroll")?.height).toBeGreaterThan(40);
  await mobile.press("id:adaptive-next-btn");
  await mobile.waitFor("Step 2 body content");
  expect(mobile.shows("id:adaptive-back-btn")).toBe(true);
});

test("Sheet clears desktop hidden titleBar controls on macOS and Windows and allows popupStyle override", async () => {
  const macApp = await open("./OverlaysFixture.tsx", {
    platform: "macos",
    width: 1280,
    height: 800,
    modules: { "nsh/desktop": { titleBar: { height: 32, left: 78, right: 0 } } },
  });
  await macApp.scroll("id:overlays-scroll", 900);
  await macApp.press("id:sheet-left-trigger");
  await macApp.waitFor("id:side-sheet-body");
  expect(macApp.layout("id:side-sheet-body")?.y).toBe(32);
  await macApp.keyboard.press("escape");
  await macApp.waitUntil(() => !macApp.shows("id:side-sheet-body"));
  await macApp.press("id:sheet-right-trigger");
  await macApp.waitFor("id:side-sheet-body");
  expect(macApp.layout("id:side-sheet-body")?.y).toBe(0);
  await macApp.keyboard.press("escape");
  await macApp.waitUntil(() => !macApp.shows("id:side-sheet-body"));
  await macApp.press("id:sheet-top-trigger");
  await macApp.waitFor("id:side-sheet-body");
  expect(macApp.layout("id:side-sheet-body")?.y).toBe(32);
  await macApp.keyboard.press("escape");
  await macApp.waitUntil(() => !macApp.shows("id:side-sheet-body"));
  await macApp.press("id:sheet-left-override-trigger");
  await macApp.waitFor("id:side-sheet-body");
  expect(macApp.layout("id:side-sheet-body")?.y).toBe(0);
  macApp.dispose();

  const winApp = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    modules: { "nsh/desktop": { titleBar: { height: 36, left: 0, right: 138 } } },
  });
  await winApp.scroll("id:overlays-scroll", 900);
  await winApp.press("id:sheet-right-trigger");
  await winApp.waitFor("id:side-sheet-body");
  expect(winApp.layout("id:side-sheet-body")?.y).toBe(36);
  await winApp.keyboard.press("escape");
  await winApp.waitUntil(() => !winApp.shows("id:side-sheet-body"));
  await winApp.press("id:sheet-left-trigger");
  await winApp.waitFor("id:side-sheet-body");
  expect(winApp.layout("id:side-sheet-body")?.y).toBe(0);
  winApp.dispose();
});

test("UI Gallery showcases all 13 overlay controls in English and Simplified Chinese", async () => {
  const app = await open("../gallery/GalleryFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
    locale: "en-US",
  });
  await app.waitFor("Navigation, menus, overlays & command (13 controls)");
  expect(app.texts()).toContain("Tabs (underline & pill with spring indicator)");
  expect(app.texts()).toContain("Menu, Submenu & ContextMenu");
  expect(app.texts()).toContain("Popover, HoverCard & Tooltip");
  expect(app.texts()).toContain("Dialog, AlertDialog & Sheet");
  expect(app.texts()).toContain("Collapsible & Accordion");
  expect(app.texts()).toContain("Command palette");
  await app.press("role:button[Dark]");
  await app.press("role:button[Reduced motion]");
  await app.press("role:button[简体中文]");
  await app.waitFor("导航、菜单、浮层与命令面板（13 个）");
  expect(app.texts()).toContain("命令面板（Command）");
});
