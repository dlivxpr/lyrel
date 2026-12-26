import { expect, test } from "nsh/test";
import {
  FADING_EDGE_LENGTH,
  resolveDensity,
  scaledMinRowHeight,
} from "./density";

test("defines the shared borderless scroll fading edge length", () => {
  expect(FADING_EDGE_LENGTH).toBe(12);
});

test("resolves compact pointer density for Desktop and desktop Web", () => {
  for (const os of ["windows", "macos", "linux", "web"]) {
    const density = resolveDensity({ desktop: true, os, fontScale: 1 });
    expect(density.family).toBe("desktop");
    expect(density.buttons).toEqual({ sm: 24, md: 28, lg: 32 });
    expect(density.icons).toEqual({ sm: 14, md: 16, lg: 16 });
    expect(density.rows).toEqual({ compact: 28, default: 32, comfortable: 36 });
    expect(density.supportsHover).toBe(true);
    expect(density.supportsTooltips).toBe(true);
    expect(density.overlayPresentation).toBe("popover");
    expect(density.fadingEdgeLength).toBe(12);
  }
});

test("resolves touch density for iOS and Android with platform minimum targets", () => {
  const ios = resolveDensity({ desktop: false, os: "ios", fontScale: 1 });
  expect(ios.family).toBe("mobile");
  expect(ios.touchTargetUnit).toBe("pt");
  expect(ios.minTouchTarget).toBe(44);
  expect(ios.buttons.sm).toBeGreaterThanOrEqual(44);
  expect(ios.rows.default).toBeGreaterThanOrEqual(44);
  expect(ios.rowMinHeightClass).toBe("min-h-11");
  expect(ios.bodyFontSize).toBeGreaterThanOrEqual(16);
  expect(ios.supportsHover).toBe(false);
  expect(ios.supportsTooltips).toBe(false);
  expect(ios.overlayPresentation).toBe("sheet");

  const android = resolveDensity({ desktop: false, os: "android", fontScale: 1 });
  expect(android.family).toBe("mobile");
  expect(android.touchTargetUnit).toBe("dp");
  expect(android.minTouchTarget).toBe(48);
  expect(android.buttons.sm).toBeGreaterThanOrEqual(48);
  expect(android.rows.default).toBeGreaterThanOrEqual(48);
  expect(android.rowMinHeightClass).toBe("min-h-11");
  expect(android.bodyFontSize).toBeGreaterThanOrEqual(16);
  expect(android.supportsHover).toBe(false);
  expect(android.supportsTooltips).toBe(false);
  expect(android.overlayPresentation).toBe("sheet");
});

test("scales mobile row minimum heights and body text upward with fontScale", () => {
  const normal = resolveDensity({ desktop: false, os: "ios", fontScale: 1 });
  const large = resolveDensity({ desktop: false, os: "ios", fontScale: 1.5 });
  expect(large.bodyFontSize).toBe(24);
  expect(large.rows.default).toBe(66);
  expect(large.rows.default).toBeGreaterThan(normal.rows.default);
  expect(scaledMinRowHeight(44, 0.8)).toBe(44);
  expect(scaledMinRowHeight(44, 1.5)).toBe(66);
});
