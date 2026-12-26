import { View, type JSX } from "nsh";
import {
  POPUP_BACKDROP_CLASS,
  POPUP_GROUP_CLASS,
  POPUP_ITEM_CLASS,
  POPUP_LIST_CLASS,
  POPUP_SURFACE_CLASS,
  controlTransitionStyle,
  effectiveReducedMotion,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
} from "../controls/styles";

/** Re-export shared popup primitives from `src/ui/controls/styles` to avoid duplication. */
export {
  POPUP_BACKDROP_CLASS,
  POPUP_GROUP_CLASS,
  POPUP_ITEM_CLASS,
  POPUP_LIST_CLASS,
  POPUP_SURFACE_CLASS,
  controlTransitionStyle,
  effectiveReducedMotion,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
};

/** Shared popup container classes for `Menu`, `ContextMenu`, and `Submenu`. */
export const MENU_POPUP_CLASS = `${POPUP_SURFACE_CLASS} min-w-44 p-1`;

/** Shared classes for individual rows inside `Menu`, `ContextMenu`, and `Submenu`. */
export const MENU_ITEM_CLASS =
  "group flex-row items-center gap-2 rounded-(--radius) px-2.5 py-1.5 text-popover-foreground hover:bg-accent hover:text-accent-foreground focus:bg-accent focus:text-accent-foreground focus-visible:ring-2 focus-visible:ring-ring data-destructive:hover:bg-destructive/10 data-destructive:focus:bg-destructive/10 disabled:opacity-50";

/** Shared classes for a separator rule between menu item groups. */
export const MENU_SEPARATOR_CLASS = "my-1 h-px bg-border";

/** Shared touch-target grabber area classes for mobile bottom sheets. */
export const SHEET_GRABBER_CLASS = "items-center justify-center py-2";

/** Default grabber pill rendered inside sheet handles. */
export function SheetGrabberHandle(): JSX.Element {
  return <View class="h-1 w-9 rounded-full bg-muted-foreground/40" />;
}
