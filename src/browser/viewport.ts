import type { BrowserPlatformMode } from "./api";

/** Stable browser viewport preset identifiers used by the desktop toolbar. */
export type BrowserViewportPresetId =
  | "responsive"
  | "iphone-se"
  | "iphone-14"
  | "iphone-14-pro-max"
  | "pixel-7"
  | "galaxy-s20"
  | "ipad-mini"
  | "ipad-air"
  | "ipad-pro-11"
  | "ipad-pro-12-9"
  | "surface-pro"
  | "laptop"
  | "desktop-1080p"
  | "desktop-1440p";

/** A viewport's display metadata and CSS frame projection. */
export interface BrowserViewportPreset {
  id: BrowserViewportPresetId;
  labelKey: string;
  width: number | null;
  height: number | null;
  frameClass: string;
}

/** The complete, ordered 14-preset browser viewport menu. */
export const BROWSER_VIEWPORT_PRESETS: readonly BrowserViewportPreset[] = [
  { id: "responsive", labelKey: "browser.viewport.responsive", width: null, height: null, frameClass: "h-full w-full" },
  { id: "iphone-se", labelKey: "browser.viewport.iphoneSE", width: 375, height: 667, frameClass: "h-[667px] w-[375px] max-h-full max-w-full" },
  { id: "iphone-14", labelKey: "browser.viewport.iphone14", width: 390, height: 844, frameClass: "h-[844px] w-[390px] max-h-full max-w-full" },
  { id: "iphone-14-pro-max", labelKey: "browser.viewport.iphone14ProMax", width: 430, height: 932, frameClass: "h-[932px] w-[430px] max-h-full max-w-full" },
  { id: "pixel-7", labelKey: "browser.viewport.pixel7", width: 412, height: 915, frameClass: "h-[915px] w-[412px] max-h-full max-w-full" },
  { id: "galaxy-s20", labelKey: "browser.viewport.galaxyS20", width: 360, height: 800, frameClass: "h-[800px] w-[360px] max-h-full max-w-full" },
  { id: "ipad-mini", labelKey: "browser.viewport.ipadMini", width: 768, height: 1024, frameClass: "h-[1024px] w-[768px] max-h-full max-w-full" },
  { id: "ipad-air", labelKey: "browser.viewport.ipadAir", width: 820, height: 1180, frameClass: "h-[1180px] w-[820px] max-h-full max-w-full" },
  { id: "ipad-pro-11", labelKey: "browser.viewport.ipadPro11", width: 834, height: 1194, frameClass: "h-[1194px] w-[834px] max-h-full max-w-full" },
  { id: "ipad-pro-12-9", labelKey: "browser.viewport.ipadPro129", width: 1024, height: 1366, frameClass: "h-[1366px] w-[1024px] max-h-full max-w-full" },
  { id: "surface-pro", labelKey: "browser.viewport.surfacePro", width: 912, height: 1368, frameClass: "h-[1368px] w-[912px] max-h-full max-w-full" },
  { id: "laptop", labelKey: "browser.viewport.laptop", width: 1366, height: 768, frameClass: "h-[768px] w-[1366px] max-h-full max-w-full" },
  { id: "desktop-1080p", labelKey: "browser.viewport.desktop1080p", width: 1920, height: 1080, frameClass: "h-[1080px] w-[1920px] max-h-full max-w-full" },
  { id: "desktop-1440p", labelKey: "browser.viewport.desktop1440p", width: 2560, height: 1440, frameClass: "h-[1440px] w-[2560px] max-h-full max-w-full" },
];

export const DEFAULT_BROWSER_VIEWPORT_ID: BrowserViewportPresetId = "responsive";

/** Returns a preset by id, falling back to Responsive for persisted/foreign ids. */
export function getBrowserViewportPreset(id: string | null | undefined): BrowserViewportPreset {
  return BROWSER_VIEWPORT_PRESETS.find((preset) => preset.id === id) ?? BROWSER_VIEWPORT_PRESETS[0];
}

/** Normalizes a persisted viewport id to the closed preset set. */
export function normalizeBrowserViewportId(id: string | null | undefined): BrowserViewportPresetId {
  return getBrowserViewportPreset(id).id;
}

/** Native browser feature gates. WebView2 is the only implemented desktop surface today. */
export function resolveBrowserFeatureCapabilities(os: string): {
  nativeSurface: boolean;
  viewportPresets: boolean;
  screenshot: boolean;
  elementAnnotation: false;
  devtools: false;
} {
  const nativeSurface = os === "windows";
  return {
    nativeSurface,
    viewportPresets: nativeSurface,
    screenshot: nativeSurface,
    elementAnnotation: false,
    devtools: false,
  };
}

/** Whether the native desktop surface should be rendered rather than a degradation card. */
export function supportsBrowserNativeSurface(os: string, mode: BrowserPlatformMode): boolean {
  return mode === "desktop" && resolveBrowserFeatureCapabilities(os).nativeSurface;
}
