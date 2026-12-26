import { type Bounds, type JSX, type MacOSProps, type Size, type ViewRef, type WindowsProps } from "nsh";
import {
  Popover as BasePopover,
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

/** Props for the styled [`Popover`] wrapping `nsh/base` `Popover`. */
export interface PopoverProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Preferred side of the trigger. Defaults to `"bottom"`. */
  placement?: Placement;
  /** Alignment along the trigger edge. Defaults to `"center"`. */
  align?: Align;
  /** Gap between trigger and popup in points. */
  offset?: number;
  /** Safe-area margin in points. */
  margin?: number;
  /** Escape / Android back dismisses the popover (default `true`). */
  closeOnEscape?: boolean;
  /** Pressing outside dismisses the popover (default `true`). */
  closeOnPressOutside?: boolean;
  /** Optional external element ref to anchor placement against. */
  anchor?: ViewRef | null;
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
  /** Additional classes for the popup surface. */
  popupClass?: string | null;
  /** Element that toggles the popover when pressed. */
  trigger?: JSX.Element;
  /** Popover body content. */
  children?: JSX.Element;
  /** Fired when open state changes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired when the popup finishes opening. */
  onOpen?: () => void;
  /** Fired when the popup finishes closing. */
  onClose?: () => void;
  /** Fired when dismissed via Escape, back, or outside press. */
  onCancel?: () => void;
  /** Fired after popup placement is computed. */
  onPosition?: (event: { placement: Placement; bounds: Bounds; available: Size }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Popover` with semantic popover surface,
 * native enter/exit transitions, outside-press/Escape dismissal, and
 * reduced-motion fallback.
 */
export function Popover(props: PopoverProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  return (
    <BasePopover
      testID={props.testID}
      open={props.open}
      defaultOpen={props.defaultOpen}
      placement={props.placement}
      align={props.align}
      offset={props.offset}
      margin={props.margin}
      closeOnEscape={props.closeOnEscape ?? true}
      closeOnPressOutside={props.closeOnPressOutside ?? true}
      anchor={props.anchor}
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
      onCancel={props.onCancel}
      onPosition={props.onPosition}
    >
      {props.children}
    </BasePopover>
  );
}
