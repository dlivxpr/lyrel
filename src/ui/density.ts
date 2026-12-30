import { fontScale, platform, windowSize } from "nsh";

/** Shared fading edge length for borderless `Scroll` / `List` edges. */
export const FADING_EDGE_LENGTH = 12;

/** Width at which compact presentation gives way to the dock/split presentation. */
export const COMPACT_VIEWPORT_MIN_WIDTH = 600;

/** Returns whether a finite viewport uses the compact presentation. */
export function isCompactViewport(width: number): boolean {
  return Number.isFinite(width) && width < COMPACT_VIEWPORT_MIN_WIDTH;
}

/** Graphic interaction family supported in Phase 1. */
export type InteractionFamily = "desktop" | "mobile";

/** Overlay presentation default for menus, selects, and secondary panels. */
export type OverlayPresentation = "popover" | "sheet";

/** Input description for resolving platform density. */
export interface DensityInput {
  desktop: boolean;
  os: string;
  fontScale?: number;
  viewportWidth?: number;
  pointer?: boolean;
  touch?: boolean;
}

/** Resolved control, icon, row, and typography scale for a target family. */
export interface DensitySpec {
  family: InteractionFamily;
  touchTargetUnit: "pt" | "dp";
  minTouchTarget: number;
  buttons: {
    sm: number;
    md: number;
    lg: number;
  };
  icons: {
    xs: number;
    sm: number;
    md: number;
    lg: number;
  };
  rows: {
    compact: number;
    default: number;
    comfortable: number;
  };
  rowMinHeightClass: string;
  bodyFontSize: number;
  supportsHover: boolean;
  supportsTooltips: boolean;
  overlayPresentation: OverlayPresentation;
  fadingEdgeLength: number;
  layout: {
    compact: boolean;
    dock: boolean;
    settingsColumns: 1 | 2 | 3;
    inlineRename: boolean;
  };
}

/** Scale a minimum row height upward with `fontScale` without ever shrinking below its floor. */
export function scaledMinRowHeight(baseHeight: number, scale: number): number {
  const effectiveScale = Number.isFinite(scale) && scale > 1 ? scale : 1;
  return Math.ceil(baseHeight * effectiveScale);
}

/** Resolve Desktop/Web pointer density or Mobile touch density. */
export function resolveDensity(input: DensityInput): DensitySpec {
  const scale = input.fontScale ?? 1;
  const effectiveScale = Number.isFinite(scale) && scale > 0 ? scale : 1;

  const width = input.viewportWidth ?? (input.desktop ? 1440 : 390);
  const isPointerFamily = input.pointer ?? input.desktop;
  const isTouch = input.touch ?? !input.desktop;
  const layout = {
    compact: isCompactViewport(width),
    dock: !isCompactViewport(width),
    settingsColumns: width >= 1280 ? 3 as const : width >= 720 ? 2 as const : 1 as const,
    inlineRename: width >= 992,
  };

  if (input.desktop && isPointerFamily && !isTouch) {
    return {
      family: "desktop",
      touchTargetUnit: "pt",
      minTouchTarget: 24,
      buttons: {
        sm: 28,
        md: 32,
        lg: 36,
      },
      icons: {
        xs: 12,
        sm: 14,
        md: 16,
        lg: 20,
      },
      rows: {
        compact: scaledMinRowHeight(28, effectiveScale),
        default: scaledMinRowHeight(32, effectiveScale),
        comfortable: scaledMinRowHeight(36, effectiveScale),
      },
      rowMinHeightClass: "min-h-8",
      bodyFontSize: Math.round(14 * effectiveScale),
      supportsHover: true,
      supportsTooltips: true,
      overlayPresentation: "popover",
      fadingEdgeLength: FADING_EDGE_LENGTH,
      layout,
    };
  }

  const isAndroid = input.os === "android";
  const minTouchTarget = isAndroid ? 48 : 44;

  return {
    family: "mobile",
    touchTargetUnit: isAndroid ? "dp" : "pt",
    minTouchTarget,
    buttons: {
      sm: isAndroid ? 48 : 44,
      md: isAndroid ? 48 : 44,
      lg: Math.max(minTouchTarget, 52),
    },
    icons: {
      xs: 14,
      sm: 18,
      md: 20,
      lg: 22,
    },
    rows: {
      compact: scaledMinRowHeight(minTouchTarget, effectiveScale),
      default: scaledMinRowHeight(minTouchTarget, effectiveScale),
      comfortable: scaledMinRowHeight(Math.max(minTouchTarget, 52), effectiveScale),
    },
    rowMinHeightClass: "min-h-11",
    bodyFontSize: Math.max(16, Math.round(16 * effectiveScale)),
    supportsHover: false,
    supportsTooltips: false,
    overlayPresentation: "sheet",
    fadingEdgeLength: FADING_EDGE_LENGTH,
    layout,
  };
}

/** Reactive accessor returning density for the current platform and `fontScale()`. */
export function currentDensity(): DensitySpec {
  const os = platform.name === "android" ? "android" : platform.os;
  return resolveDensity({
    desktop: platform.desktop,
    os,
    fontScale: fontScale(),
    viewportWidth: windowSize().width,
    pointer: platform.idiom === "desktop" || platform.idiom === "terminal",
    touch: platform.idiom !== "desktop" && platform.idiom !== "terminal",
  });
}
