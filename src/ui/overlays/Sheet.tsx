import { type JSX, type SheetDetent, type StyleProp, type ViewStyle } from "nsh";
import {
  Sheet as BaseSheet,
  type OpenChangeReason,
  type Placement,
} from "nsh/base";
import { isAvailable as desktopAvailable, titleBar } from "nsh/desktop";
import {
  POPUP_BACKDROP_CLASS,
  SHEET_GRABBER_CLASS,
  SheetGrabberHandle,
} from "./styles";

/** Props for the styled [`Sheet`] wrapping `nsh/base` `Sheet`. */
export interface SheetProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Edge from which the sheet slides in. Defaults to `"bottom"`. */
  side?: Placement;
  /** Escape / Android back dismisses the sheet (default `true`). */
  closeOnEscape?: boolean;
  /** Pressing the backdrop dismisses the sheet (default `true`). */
  closeOnBackdropPress?: boolean;
  /** Enables downward swipe-to-dismiss on bottom sheets (default `true`). */
  closeOnSwipe?: boolean;
  /** Moves keyboard focus to the first control inside on open (default `true`). */
  autoFocus?: boolean;
  /** Resting heights for a bottom sheet (`"medium"`, `"large"`, `{ height }`, `{ fraction }`). */
  detents?: SheetDetent[];
  /** Controlled resting detent. */
  detent?: SheetDetent | null;
  /** Initial uncontrolled resting detent. */
  defaultDetent?: SheetDetent | null;
  /** Shows a grabber handle at the top of a bottom sheet (defaults to `true` when `detents` are given). */
  grabber?: boolean;
  /** Accessible name for the grabber handle. */
  grabberAccessibilityLabel?: string | null;
  /** Optional footer pinned at the bottom of the visible sheet area. */
  footer?: JSX.Element;
  /** Additional classes for the footer container. */
  footerClass?: string | null;
  /** Inline style for the footer container. */
  footerStyle?: StyleProp<ViewStyle>;
  /** Additional classes for the sheet panel. */
  popupClass?: string | null;
  /** Inline style for the sheet panel. */
  popupStyle?: StyleProp<ViewStyle>;
  /** Additional classes for the backdrop layer. */
  backdropClass?: string | null;
  /** Inline style for the backdrop layer. */
  backdropStyle?: StyleProp<ViewStyle>;
  /** Accessible dialog title announced by screen readers. */
  accessibilityLabel?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes on host wrapper. */
  class?: string;
  /** Sheet body content. */
  children?: JSX.Element;
  /** Fired when user dismissal closes the sheet with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired once the sheet finishes sliding in. */
  onOpen?: () => void;
  /** Fired once the sheet finishes closing. */
  onClose?: () => void;
  /** Fired on close attempts (Escape, back, backdrop press, swipe). */
  onCancel?: () => void;
  /** Fired when the user drags or adjusts the sheet to another detent. */
  onDetentChange?: (event: { detent: SheetDetent }) => void;
}

function resolveSheetSurfaceClass(side: Placement): string {
  if (side === "top") {
    return "overflow-hidden rounded-b-(--radius) border-b border-border bg-popover text-popover-foreground shadow-lg";
  }
  if (side === "left") {
    return "overflow-hidden rounded-r-(--radius) border-r border-border bg-popover text-popover-foreground shadow-lg";
  }
  if (side === "right") {
    return "overflow-hidden rounded-l-(--radius) border-l border-border bg-popover text-popover-foreground shadow-lg";
  }
  return "overflow-hidden rounded-t-(--radius) border-t border-border bg-popover text-popover-foreground shadow-lg";
}

function resolveDesktopTitleBarTopOffset(side: Placement): number {
  if (!desktopAvailable || side === "bottom") return 0;
  const area = titleBar();
  if (area.height <= 0) return 0;
  if (side === "left") return area.left > 0 ? area.height : 0;
  if (side === "right") return area.right > 0 ? area.height : 0;
  return area.left > 0 || area.right > 0 ? area.height : 0;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Sheet` with edge-aware semantic surface,
 * grabber styling, pinned footer styling, bottom-sheet `detents`, and automatic
 * desktop hidden-titleBar clearance for `left`, `right`, and `top` sheets
 * (caller `popupStyle` overrides it when needed).
 * `Sheet` drives slide/fade motion natively (no `popupStartingClass`/`popupEndingClass`)
 * and snaps automatically under system reduced motion.
 */
export function Sheet(props: SheetProps): JSX.Element {
  const side = () => props.side ?? "bottom";
  const showGrabber = () => props.grabber ?? (side() === "bottom" && (props.detents?.length ?? 0) > 0);
  const resolvedPopupStyle = (): StyleProp<ViewStyle> => {
    const topOffset = resolveDesktopTitleBarTopOffset(side());
    if (topOffset <= 0) return props.popupStyle;
    const clearance: ViewStyle = { top: topOffset };
    return props.popupStyle ? [clearance, props.popupStyle] : clearance;
  };

  return (
    <BaseSheet
      testID={props.testID}
      open={props.open}
      defaultOpen={props.defaultOpen}
      side={side()}
      closeOnEscape={props.closeOnEscape ?? true}
      closeOnBackdropPress={props.closeOnBackdropPress ?? true}
      closeOnSwipe={props.closeOnSwipe ?? true}
      autoFocus={props.autoFocus ?? true}
      detents={props.detents}
      detent={props.detent}
      defaultDetent={props.defaultDetent}
      grabber={showGrabber()}
      grabberClass={SHEET_GRABBER_CLASS}
      grabberContent={<SheetGrabberHandle />}
      grabberAccessibilityLabel={props.grabberAccessibilityLabel}
      footer={props.footer}
      footerClass={`border-t border-border bg-popover px-4 py-3 ${props.footerClass ?? ""}`}
      footerStyle={props.footerStyle}
      popupClass={`${resolveSheetSurfaceClass(side())} ${props.popupClass ?? ""}`}
      popupStyle={resolvedPopupStyle()}
      backdropClass={props.backdropClass ?? POPUP_BACKDROP_CLASS}
      backdropStyle={props.backdropStyle}
      accessibilityLabel={props.accessibilityLabel}
      class={props.class}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      onDetentChange={props.onDetentChange}
    >
      {props.children}
    </BaseSheet>
  );
}
