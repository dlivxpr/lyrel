import { type Bounds, type JSX, type MacOSProps, type Size, type WindowsProps } from "nsh";
import {
  HoverCard as BaseHoverCard,
  type Align,
  type OpenChangeReason,
  type Placement,
} from "nsh/base";
import {
  POPUP_SURFACE_CLASS,
  effectiveReducedMotion,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
} from "./styles";

/** Props for the styled [`HoverCard`] wrapping `nsh/base` `HoverCard`. */
export interface HoverCardProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Delay before hover opens the card in ms (default `600`). */
  openDelay?: number;
  /** Delay before leaving both trigger and card closes it in ms (default `300`). */
  closeDelay?: number;
  /** Preferred side of the trigger. Defaults to `"bottom"`. */
  placement?: Placement;
  /** Alignment along the trigger edge. Defaults to `"center"`. */
  align?: Align;
  /** Gap between trigger and card in points. */
  offset?: number;
  /** Safe-area margin in points. */
  margin?: number;
  /** Optional macOS window material props for popup surface. */
  popupMacos?: MacOSProps;
  /** Optional Windows Acrylic backdrop props for popup surface. */
  popupWindows?: WindowsProps;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes on root wrapper. */
  class?: string;
  /** Additional classes for the card surface. */
  popupClass?: string | null;
  /** Trigger element (hover on desktop, tap toggle on touch devices). */
  trigger?: JSX.Element;
  /** Preview card content. Never place critical touch-only actions exclusively here. */
  children?: JSX.Element;
  /** Fired when open state changes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired when the card finishes opening. */
  onOpen?: () => void;
  /** Fired when the card finishes closing. */
  onClose?: () => void;
  /** Fired after popup placement is computed. */
  onPosition?: (event: { placement: Placement; bounds: Bounds; available: Size }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `HoverCard` with native enter/exit
 * transitions and reduced-motion fallback. Opens on pointer rest on desktop
 * and toggles on tap on touch devices — avoid placing hover-only critical
 * actions inside a hover card.
 */
export function HoverCard(props: HoverCardProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  return (
    <BaseHoverCard
      testID={props.testID}
      open={props.open}
      defaultOpen={props.defaultOpen}
      openDelay={props.openDelay}
      closeDelay={props.closeDelay}
      placement={props.placement}
      align={props.align}
      offset={props.offset}
      margin={props.margin}
      popupMacos={props.popupMacos}
      popupWindows={props.popupWindows}
      popupClass={`${POPUP_SURFACE_CLASS} p-3 ${props.popupClass ?? ""}`}
      popupStyle={popupTransitionStyle(reduced())}
      popupStartingClass={popupStartingClass(reduced())}
      popupEndingClass={popupEndingClass(reduced())}
      class={props.class}
      trigger={props.trigger}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onPosition={props.onPosition}
    >
      {props.children}
    </BaseHoverCard>
  );
}
