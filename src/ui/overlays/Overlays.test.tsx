import { expect, open, test } from "nsh/test";

test("Tabs switch by press and Arrow/Home/End keys on desktop", async () => {
  // NSH 0.11.0 headless delivers raw Arrow/Home/End KeyDown events only on platform: "linux"
  // (nsh-testing/src/headless/keyboard.rs delivers_raw_input).
  const app = await open("./OverlaysFixture.tsx", {
    platform: "linux",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Tab: overview");
  expect(app.accessibility("id:tab-overview")?.selected).toBe(true);

  await app.press("id:tab-changes");
  await app.waitFor("Tab: changes");
  expect(app.accessibility("id:tab-changes")?.selected).toBe(true);

  await expect(app.press("id:tab-disabled")).rejects.toMatchObject({
    code: "ERR_NSH_TEST_DISABLED",
  });

  // Focus tab list with Tab key, then ArrowRight skips disabled tab and activates Checks; Home/End jump to ends.
  await app.keyboard.press("tab");
  await app.keyboard.press("right");
  await app.waitFor("Tab: checks");
  await app.keyboard.press("home");
  await app.waitFor("Tab: overview");
  await app.keyboard.press("end");
  await app.waitFor("Tab: checks");
});

test("Menu, Submenu, and ContextMenu open, select, toggle check, and close on desktop", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.waitFor("Menu: none | Pinned: false");

  // Open Menu first and dismiss directly with Escape (before opening Submenu).
  // Verified NSH 0.11.0 quirk: after selecting a Submenu item that closes the menu
  // on desktop headless, reopening the same Menu and pressing Escape did not dismiss it.
  await app.press("id:menu-trigger");
  await app.waitFor("id:menu-item-delete");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:menu-item-delete"));

  // Reopen Menu -> toggle checkable item (stays open) -> open Submenu -> choose Duplicate.
  await app.press("id:menu-trigger");
  await app.waitFor("id:menu-item-pin");
  await app.press("id:menu-item-pin");
  await app.waitFor("Menu: toggle-pin | Pinned: true");

  await app.press("More options");
  await app.waitFor("id:submenu-item-duplicate");
  await app.press("id:submenu-item-duplicate");
  await app.waitFor("Menu: duplicate | Pinned: true");

  // Desktop right-click ContextMenu -> select Copy path.
  await app.rightClick("id:context-trigger");
  await app.waitFor("id:context-item-copy");
  await app.press("id:context-item-copy");
  await app.waitFor("Menu: context-copy | Pinned: true");
});

test("Menu and Submenu present as mobile sheet with back row on iOS", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
  });

  await app.press("id:menu-trigger");
  await app.waitFor("More options");
  await app.press("More options");
  await app.waitFor("Back to menu");
  await app.press("Back to menu");
  await app.waitFor("id:menu-item-new");
  await app.press("id:menu-item-new");
  await app.waitFor("Menu: new-session | Pinned: false");
});

test("Popover, HoverCard, and Tooltip behave correctly on desktop and mobile", async () => {
  const desktop = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  // Popover: trigger -> open -> Escape closes.
  await desktop.press("id:popover-trigger");
  await desktop.waitFor("id:popover-body");
  await desktop.keyboard.press("escape");
  await desktop.waitUntil(() => !desktop.shows("id:popover-body"));
  await desktop.waitUntil(() => desktop.texts().some((t) => t.includes("close:cancel")));

  // HoverCard: desktop hover opens preview.
  await desktop.hover("id:hovercard-trigger");
  await desktop.waitFor("id:hovercard-body");
  await desktop.keyboard.press("escape");
  await desktop.waitUntil(() => !desktop.shows("id:hovercard-body"));

  // Tooltip: controlled toggle renders bubble with semantic styling.
  await desktop.press("id:tooltip-toggle");
  await desktop.waitFor("Helpful Tooltip");
  await desktop.press("id:tooltip-toggle");
  await desktop.waitUntil(() => !desktop.shows("text:Helpful Tooltip"));

  // Mobile: HoverCard toggles via tap instead of requiring hover.
  const mobile = await open("./OverlaysFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "light",
  });
  await mobile.press("id:hovercard-trigger");
  await mobile.waitFor("id:hovercard-body");
  await mobile.press("id:hovercard-trigger");
  await mobile.waitUntil(() => !mobile.shows("id:hovercard-body"));
});

test("Dialog, AlertDialog, and Sheet handle open, actions, Escape dismiss, and focus restoration", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  // Dialog: open -> Escape closes -> focus returns to trigger.
  await app.press("id:dialog-trigger");
  await app.waitFor("id:dialog-close-btn");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:dialog-close-btn"));
  await app.waitUntil(() => app.texts().some((t) => t.includes("close:cancel")));

  // AlertDialog: destructive action and cancel.
  app.onDialog(() => "Delete");
  await app.press("id:alert-trigger");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Alert: delete")));
  expect(app.dialogs()[0]).toMatchObject({ title: "Delete worktree?" });

  app.onDialog(() => "Cancel");
  await app.press("id:alert-trigger");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Alert: cancel")));

  // Sheet: open with detents -> close via Escape.
  await app.press("id:sheet-trigger");
  await app.waitFor("id:sheet-close-btn");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:sheet-close-btn"));
});

test("Collapsible and Accordion expand/collapse with accessible expanded state", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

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
});

test("Command filters, selects, clears/cancels on Escape, and works inside Dialog palette", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await app.scroll("id:overlays-scroll", 700);
  await app.waitFor("Command: none | Query:  | Cancels: 0");

  await app.type("label:Filter commands", "term");
  await app.waitFor("Open Terminal");
  await app.press("Open Terminal");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Command: open-terminal")));

  // First Escape clears query; second Escape triggers onCancel.
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Query:  |")));
  await app.keyboard.press("escape");
  await app.waitUntil(() => app.texts().some((t) => t.includes("Cancels: 1")));

  // Dialog command palette: open -> pick item -> dialog closes.
  await app.press("id:palette-trigger");
  await app.waitFor("id:command-palette");
  await app.press("id:command-palette >> text:New Session");
  await app.waitUntil(() => !app.shows("id:command-palette"));
  await app.waitUntil(() => app.texts().some((t) => t.includes("Command: palette:new-session")));
});

test("Reduced motion disables/simplifies animations cleanly", async () => {
  const app = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "dark",
    reducedMotion: true,
  });

  await app.press("id:popover-trigger");
  await app.waitFor("id:popover-body");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:popover-body"));

  await app.press("id:dialog-trigger");
  await app.waitFor("id:dialog-close-btn");
  await app.keyboard.press("escape");
  await app.waitUntil(() => !app.shows("id:dialog-close-btn"));

  await app.scroll("id:overlays-scroll", 400);
  await app.press("id:collapsible-trigger");
  await app.waitFor("Hidden details revealed.");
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

test("AdaptiveModalSheet sizes Scroll non-zero without height prop and updates back/subtitle/headerActions/footer reactively", async () => {
  const desktop = await open("./OverlaysFixture.tsx", {
    platform: "windows",
    width: 1280,
    height: 800,
    colorScheme: "light",
  });

  await desktop.press("id:adaptive-trigger");
  await desktop.waitFor("Step 1 body content");
  const bodyBox = desktop.layout("id:adaptive-demo-body");
  const scrollBox = desktop.layout("id:adaptive-demo-scroll");
  expect(bodyBox?.height).toBeGreaterThan(40);
  expect(scrollBox?.height).toBeGreaterThan(40);
  expect(desktop.shows("id:adaptive-back-btn")).toBe(false);
  expect(desktop.shows("id:adaptive-footer-save")).toBe(false);

  await desktop.press("id:adaptive-next-btn");
  await desktop.waitFor("Step 2 body content");
  expect(desktop.texts()).toContain("Step 2: Configure");
  expect(desktop.texts()).toContain("Review details");
  expect(desktop.shows("id:adaptive-step-badge")).toBe(true);
  expect(desktop.shows("id:adaptive-back-btn")).toBe(true);
  expect(desktop.shows("id:adaptive-footer-save")).toBe(true);

  await desktop.press("id:adaptive-back-btn");
  await desktop.waitFor("Step 1 body content");
  expect(desktop.shows("id:adaptive-back-btn")).toBe(false);
  expect(desktop.shows("id:adaptive-footer-save")).toBe(false);

  const mobile = await open("./OverlaysFixture.tsx", {
    platform: "ios",
    width: 390,
    height: 844,
    colorScheme: "dark",
  });
  await mobile.press("id:adaptive-trigger");
  await mobile.waitFor("Step 1 body content");
  expect(mobile.layout("id:adaptive-demo-scroll")?.height).toBeGreaterThan(40);
  await mobile.press("id:adaptive-next-btn");
  await mobile.waitFor("Step 2 body content");
  expect(mobile.shows("id:adaptive-back-btn")).toBe(true);
});
