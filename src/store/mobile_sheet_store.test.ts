import { expect, test } from "nsh/test";
import { commandBus } from "../actions";
import { currentRoute, navigate } from "../router";
import {
  clearMobileSheets,
  closeMobileSheet,
  handleMobileBack,
  isTabletViewport,
  listPersistentDockPanelIds,
  mobileNavDepth,
  mobilePanel,
  mobilePanelIndex,
  mobileSheets,
  mobileSheetTabCount,
  navigateMobile,
  popMobileSheet,
  pushMobileSheet,
  pushMobileSheetTab,
  resetMobileShellStore,
  resolveSwipeTargetPanel,
  setMobilePanel,
  topMobileSheet,
} from "./mobile_sheet_store";

test("viewport breakpoint selects SplitView for tablet >= 700pt and 3-panel for phone < 700pt", () => {
  expect(isTabletViewport(390)).toBe(false);
  expect(isTabletViewport(412)).toBe(false);
  expect(isTabletViewport(699)).toBe(false);
  expect(isTabletViewport(700)).toBe(true);
  expect(isTabletViewport(1024)).toBe(true);
});

test("3-panel swipe release threshold and velocity snap deterministically", () => {
  expect(mobilePanelIndex("sidebar")).toBe(0);
  expect(mobilePanelIndex("workspace")).toBe(1);
  expect(mobilePanelIndex("info")).toBe(2);

  // Small drag below threshold snaps back to current panel.
  expect(resolveSwipeTargetPanel("workspace", 20, 50, 390)).toBe("workspace");
  // Dragging right (positive dx) reveals previous panel (sidebar).
  expect(resolveSwipeTargetPanel("workspace", 120, 0, 390)).toBe("sidebar");
  // Dragging left (negative dx) reveals next panel (info).
  expect(resolveSwipeTargetPanel("workspace", -120, 0, 390)).toBe("info");
  // Fast flick switches even on short distance.
  expect(resolveSwipeTargetPanel("workspace", -15, -500, 390)).toBe("info");
  expect(resolveSwipeTargetPanel("workspace", 15, 500, 390)).toBe("sidebar");
  // Clamps at outer edges.
  expect(resolveSwipeTargetPanel("sidebar", 200, 800, 390)).toBe("sidebar");
  expect(resolveSwipeTargetPanel("info", -200, -800, 390)).toBe("info");
});

test("global Sheet stack pushes/pops regular sheets and transient Sheet tabs without polluting persistent tabs", () => {
  resetMobileShellStore();
  const initialPersistentTabs = listPersistentDockPanelIds();

  let restored = 0;
  const baseId = pushMobileSheet({
    id: "sheet-details",
    title: "Workspace details",
    description: "Quick info",
    restoreFocus: () => {
      restored += 1;
    },
  });
  expect(mobileSheets()).toHaveLength(1);
  expect(topMobileSheet()?.id).toBe(baseId);
  expect(commandBus.overlayCount()).toBe(1);
  expect(commandBus.context().overlay).toBe(true);

  const tabId = pushMobileSheetTab({
    id: "sheet-tab-subagent-1",
    target: {
      kind: "subagent",
      subagentId: "sub_01",
      title: "Subagent Runner",
    },
  });
  expect(mobileSheets()).toHaveLength(2);
  expect(mobileSheetTabCount()).toBe(1);
  expect(topMobileSheet()?.id).toBe(tabId);
  expect(topMobileSheet()?.kind).toBe("sheetTab");

  // Transient Sheet tab MUST NOT enter persistent DockArea tabs.
  expect(listPersistentDockPanelIds()).toEqual(initialPersistentTabs);
  expect(listPersistentDockPanelIds()).not.toContain(tabId);
  expect(listPersistentDockPanelIds()).not.toContain("sub_01");

  // Pop via unified commandBus Escape priority: Sheet tab first, then regular Sheet.
  expect(commandBus.handleEscape()).toBe(true);
  expect(mobileSheets()).toHaveLength(1);
  expect(topMobileSheet()?.id).toBe(baseId);

  expect(commandBus.handleEscape()).toBe(true);
  expect(mobileSheets()).toHaveLength(0);
  expect(restored).toBe(1);
  expect(commandBus.overlayCount()).toBe(0);
  expect(commandBus.context().overlay).toBe(false);

  // Removing a non-top sheet cleans up cleanly without leaking overlay entries.
  const first = pushMobileSheet({ title: "First" });
  const second = pushMobileSheet({ title: "Second" });
  expect(closeMobileSheet(first)).toBe(true);
  expect(mobileSheets().map((s) => s.id)).toEqual([second]);
  expect(popMobileSheet()?.id).toBe(second);
  expect(commandBus.overlayCount()).toBe(0);
  clearMobileSheets();
});

test("Android back handler pops strictly in order: top overlay/Sheet -> center workspace panel -> nav stack", () => {
  resetMobileShellStore();
  navigate({ kind: "home" }, { skipUrlSync: true });

  // Build state: nav stack [home -> settings], panel moved to sidebar, two stacked overlays (Sheet + Command overlay).
  navigateMobile({ kind: "settings" });
  expect(currentRoute().kind).toBe("settings");
  expect(mobileNavDepth()).toBe(1);

  setMobilePanel("sidebar");
  expect(mobilePanel()).toBe("sidebar");

  pushMobileSheet({ id: "s1", title: "Base sheet" });
  let dialogDismissed = false;
  const popDialog = commandBus.pushOverlay({
    id: "top-dialog",
    dismiss: () => {
      dialogDismissed = true;
    },
  });

  // 1a. Topmost overlay (Dialog) closes first.
  expect(handleMobileBack()).toBe(true);
  expect(dialogDismissed).toBe(true);
  expect(mobileSheets()).toHaveLength(1);
  expect(mobilePanel()).toBe("sidebar");
  expect(currentRoute().kind).toBe("settings");

  // 1b. Next back pops the Sheet.
  expect(handleMobileBack()).toBe(true);
  expect(mobileSheets()).toHaveLength(0);
  expect(mobilePanel()).toBe("sidebar");
  expect(currentRoute().kind).toBe("settings");

  // 2. Next back returns to Center panel ("workspace").
  expect(handleMobileBack()).toBe(true);
  expect(mobilePanel()).toBe("workspace");
  expect(currentRoute().kind).toBe("settings");

  // 3. Next back pops the navigation stack back to "home".
  expect(handleMobileBack()).toBe(true);
  expect(currentRoute().kind).toBe("home");
  expect(mobileNavDepth()).toBe(0);

  // 4. At root with no overlay and on center panel -> returns false (allow system exit).
  expect(handleMobileBack()).toBe(false);

  popDialog();
  resetMobileShellStore();
});
