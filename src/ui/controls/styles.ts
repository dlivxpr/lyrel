import { context, reduceMotion, type ViewStyle } from "nsh";
import { currentDensity } from "../density";
import {
  motionDuration,
  motionEasing,
  motionReducedDuration,
  motionScale,
} from "../motion";

/** Shared density-aware control size scale across `src/ui/`. */
export type ControlSize = "sm" | "md" | "lg";

/** Shared CSS cubic-bezier settle easing derived from motion tokens. */
export const SETTLE_EASING = `cubic-bezier(${motionEasing.settle.join(", ")})` as const;

/** Shared CSS cubic-bezier enter easing derived from motion tokens. */
export const ENTER_EASING = `cubic-bezier(${motionEasing.enter.join(", ")})` as const;

/**
 * Optional reduced-motion override context (reactive accessor) so surfaces such
 * as the UI Gallery can dynamically toggle reduced-motion previews across all
 * descendant controls.
 */
export const MotionPreferenceContext = context<(() => boolean | null) | null>(null);

/** Resolve effective reduced-motion setting: explicit prop → context → system. */
export function effectiveReducedMotion(override?: boolean): boolean {
  const ctx = MotionPreferenceContext();
  return override ?? ctx?.() ?? reduceMotion();
}

/** Resolve density-aware frame height for a control size. */
export function controlHeight(size: ControlSize = "md"): number {
  const density = currentDensity();
  if (density.family === "mobile") return density.buttons[size];
  return density.buttons[size];
}

/** Resolve density-aware text class keeping Mobile body copy at >= 16pt. */
export function controlTextSizeClass(size: ControlSize = "md"): string {
  if (currentDensity().family === "mobile") {
    return "text-base";
  }
  return size === "sm" ? "text-xs" : "text-sm";
}

/** Resolve density-aware horizontal padding class for buttons and inputs. */
export function controlPaddingXClass(size: ControlSize = "md"): string {
  if (size === "sm") return "px-3";
  if (size === "lg") return "px-5";
  return currentDensity().family === "mobile" ? "px-6" : "px-4";
}

/** Build native transition inline style honoring reduced motion. */
export function controlTransitionStyle(
  reduced: boolean,
  property: string,
  durationKey: "fast" | "normal" | "slow" = "fast",
): ViewStyle {
  const duration = reduced
    ? motionReducedDuration[durationKey]
    : motionDuration[durationKey];
  return {
    transitionProperty: property,
    transitionDuration: duration,
    transitionTimingFunction: SETTLE_EASING,
  };
}

/** Build native press transform style honoring reduced motion. */
export function controlActiveScaleStyle(reduced: boolean): ViewStyle {
  return {
    transform: [{ scale: reduced ? motionScale.normal : motionScale.pressed }],
  };
}

/** Shared Tailwind classes for anchored overlay popups and sheets (`Select`, `Combobox`). */
export const POPUP_SURFACE_CLASS =
  "overflow-hidden rounded-(--radius) border border-border-accent bg-surface-1 text-popover-foreground shadow-md";

/** Shared Tailwind classes for popup backdrop dim layers. */
export const POPUP_BACKDROP_CLASS = "bg-foreground/30";

/** Shared Tailwind classes for scrollable option lists inside popups. */
export const POPUP_LIST_CLASS = "p-1";

/** Shared Tailwind classes for individual option rows inside `Select` and `Combobox`. */
export const POPUP_ITEM_CLASS =
  "group flex-row items-center justify-between gap-2 rounded-(--radius) px-2.5 py-1.5 text-sm text-popover-foreground focus:bg-accent focus:text-accent-foreground selected:bg-accent/60 selected:font-medium disabled:opacity-50";

/** Shared Tailwind classes for section group headers inside option lists. */
export const POPUP_GROUP_CLASS =
  "px-2.5 py-1 text-xs font-medium text-muted-foreground";

/** Starting entrance classes for anchored popups, honoring reduced motion. */
export function popupStartingClass(reduced: boolean): string {
  return reduced ? "opacity-0" : "opacity-0 scale-95 -translate-y-1";
}

/** Exit classes for anchored popups, honoring reduced motion. */
export function popupEndingClass(reduced: boolean): string {
  return reduced ? "opacity-0" : "opacity-0 scale-95 -translate-y-1";
}

/** Transition inline style for anchored popups, honoring reduced motion. */
export function popupTransitionStyle(reduced: boolean): ViewStyle {
  return {
    transitionProperty: reduced ? "opacity" : "opacity, transform",
    transitionDuration: reduced ? motionReducedDuration.normal : motionDuration.normal,
    transitionTimingFunction: ENTER_EASING,
  };
}
