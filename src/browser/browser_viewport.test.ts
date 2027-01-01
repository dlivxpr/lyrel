import { expect, test } from "nsh/test";
import {
  BROWSER_VIEWPORT_PRESETS,
  getBrowserViewportPreset,
  normalizeBrowserViewportId,
  normalizeBrowserZoom,
  parseBrowserCustomDimension,
  resolveBrowserFeatureCapabilities,
  resolveBrowserViewportIcon,
  resolveViewportFrameDimensions,
} from "./viewport";
import {
  ensureBrowserTab,
  getBrowserOpenTabCount,
  getBrowserProfileColor,
  getBrowserTab,
  resetBrowserStore,
  setBrowserProfileColor,
  setBrowserTabCustomViewport,
  setBrowserTabProfile,
  setBrowserTabViewport,
  setBrowserTabZoom,
  updateBrowserTab,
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
  expect(resolveBrowserViewportIcon("responsive")).toBe("maximize");
  expect(resolveBrowserViewportIcon("iphone-14")).toBe("smartphone");
  expect(resolveBrowserViewportIcon("ipad-air")).toBe("tablet");
  expect(resolveBrowserViewportIcon("desktop-1080p")).toBe("monitor");
  expect(resolveBrowserViewportIcon("custom")).toBe("monitor");
});

test("browser native feature projection enables desktop native surfaces on Windows, macOS, and Linux", () => {
  expect(resolveBrowserFeatureCapabilities("windows")).toEqual({
    nativeSurface: true,
    viewportPresets: true,
    screenshot: true,
    elementAnnotation: true,
    devtools: false,
  });
  expect(resolveBrowserFeatureCapabilities("macos")).toEqual({
    nativeSurface: true,
    viewportPresets: true,
    screenshot: false,
    elementAnnotation: false,
    devtools: false,
  });
  expect(resolveBrowserFeatureCapabilities("linux").nativeSurface).toBe(true);
  expect(resolveBrowserFeatureCapabilities("web").nativeSurface).toBe(false);
  expect(resolveBrowserFeatureCapabilities("web").screenshot).toBe(false);
});

test("browser tab viewport, custom dimensions, zoom, profile color, and open tab count state work accurately", () => {
  resetBrowserStore();
  ensureBrowserTab({
    tabId: "browser:test",
    hostId: "host",
    workspaceId: "workspace",
    route: "host:workspace",
    viewportId: "pixel-7",
  });
  expect(getBrowserTab("browser:test")?.viewportId).toBe("pixel-7");
  expect(getBrowserTab("browser:test")?.canGoBack).toBe(false);
  expect(getBrowserTab("browser:test")?.canGoForward).toBe(false);
  expect(getBrowserOpenTabCount("host:workspace", "default")).toBe(1);

  setBrowserTabViewport("browser:test", "future-device");
  expect(getBrowserTab("browser:test")?.viewportId).toBe("responsive");

  expect(parseBrowserCustomDimension("640")).toBe(640);
  expect(parseBrowserCustomDimension("100")).toBeNull();
  expect(parseBrowserCustomDimension("5000")).toBeNull();
  expect(parseBrowserCustomDimension("abc")).toBeNull();

  setBrowserTabCustomViewport("browser:test", 640, 480);
  setBrowserTabZoom("browser:test", 0.75);
  expect(getBrowserTab("browser:test")?.viewportMode).toBe("custom");
  expect(getBrowserTab("browser:test")?.zoom).toBe(0.75);
  expect(normalizeBrowserZoom(0.73)).toBe(0.75);

  expect(
    resolveViewportFrameDimensions({
      viewportMode: "custom",
      customWidth: 640,
      customHeight: 480,
      zoom: 0.75,
    }),
  ).toEqual({ width: 480, height: 360, zoom: 0.75 });

  expect(getBrowserProfileColor("host:workspace", "default")).toBeNull();
  setBrowserProfileColor("host:workspace", "work", "emerald");
  expect(getBrowserProfileColor("host:workspace", "work")).toBe("emerald");

  updateBrowserTab("browser:test", { canGoBack: true, canGoForward: true });
  expect(getBrowserTab("browser:test")?.canGoBack).toBe(true);
  expect(getBrowserTab("browser:test")?.canGoForward).toBe(true);

  setBrowserTabProfile("browser:test", "work");
  expect(getBrowserTab("browser:test")?.canGoBack).toBe(false);
  expect(getBrowserTab("browser:test")?.canGoForward).toBe(false);
  expect(getBrowserOpenTabCount("host:workspace", "default")).toBe(0);
  expect(getBrowserOpenTabCount("host:workspace", "work")).toBe(1);
});
