import { expect, test } from "nsh/test";
import {
  BROWSER_VIEWPORT_PRESETS,
  getBrowserViewportPreset,
  normalizeBrowserViewportId,
  resolveBrowserFeatureCapabilities,
} from "./viewport";
import {
  ensureBrowserTab,
  getBrowserTab,
  resetBrowserStore,
  setBrowserTabViewport,
} from "./store";

test("browser viewport projection exposes the complete 14-preset device set", () => {
  expect(BROWSER_VIEWPORT_PRESETS).toHaveLength(14);
  expect(new Set(BROWSER_VIEWPORT_PRESETS.map((preset) => preset.id)).size).toBe(14);
  expect(BROWSER_VIEWPORT_PRESETS[0]).toEqual({
    id: "responsive",
    labelKey: "browser.viewport.responsive",
    width: null,
    height: null,
    frameClass: "h-full w-full",
  });
  expect(getBrowserViewportPreset("iphone-14").width).toBe(390);
  expect(getBrowserViewportPreset("ipad-pro-12-9").height).toBe(1366);
  expect(normalizeBrowserViewportId("future-device")).toBe("responsive");
});

test("browser native feature projection only advertises implemented Windows commands", () => {
  expect(resolveBrowserFeatureCapabilities("windows")).toEqual({
    nativeSurface: true,
    viewportPresets: true,
    screenshot: true,
    elementAnnotation: false,
    devtools: false,
  });
  expect(resolveBrowserFeatureCapabilities("macos").nativeSurface).toBe(false);
  expect(resolveBrowserFeatureCapabilities("web").screenshot).toBe(false);
});

test("browser tab viewport state persists per tab and normalizes unknown ids", () => {
  resetBrowserStore();
  ensureBrowserTab({
    tabId: "browser:test",
    hostId: "host",
    workspaceId: "workspace",
    route: "host:workspace",
    viewportId: "pixel-7",
  });
  expect(getBrowserTab("browser:test")?.viewportId).toBe("pixel-7");
  setBrowserTabViewport("browser:test", "future-device");
  expect(getBrowserTab("browser:test")?.viewportId).toBe("responsive");
});
