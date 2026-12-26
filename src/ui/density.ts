import { fontScale, platform } from "nsh";

/** Shared fading edge length for borderless `Scroll` / `List` edges. */
export const FADING_EDGE_LENGTH = 12;

/** Graphic interaction family supported in Phase 1. */
export type InteractionFamily = "desktop" | "mobile";

/** Overlay presentation default for menus, selects, and secondary panels. */
export type OverlayPresentation = "popover" | "sheet";

/** Input description for resolving platform density. */
export interface DensityInput {
  desktop: boolean;
  os: string;
  fontScale?: number;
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

  if (input.desktop) {
    return {
      family: "desktop",
      touchTargetUnit: "pt",
      minTouchTarget: 24,
      buttons: {
        sm: 24,
        md: 28,
        lg: 32,
      },
      icons: {
        sm: 14,
        md: 16,
        lg: 16,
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
    };
  }

  const isAndroid = input.os === "android";
  const minTouchTarget = isAndroid ? 48 : 44;

  return {
    family: "mobile",
    touchTargetUnit: isAndroid ? "dp" : "pt",
    minTouchTarget,
    buttons: {
      sm: minTouchTarget,
      md: minTouchTarget,
      lg: Math.max(minTouchTarget, 52),
    },
    icons: {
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
  };
}

/** Reactive accessor returning density for the current platform and `fontScale()`. */
export function currentDensity(): DensitySpec {
  return resolveDensity({
    desktop: platform.desktop,
    os: platform.os,
    fontScale: fontScale(),
  });
}
