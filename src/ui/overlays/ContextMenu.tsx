import { type Bounds, type JSX, type MacOSProps, type Size, type WindowsProps } from "nsh";
import {
  ContextMenu as BaseContextMenu,
  type MenuButtonItem,
  type MenuPresentation,
  type OpenChangeReason,
  type Placement,
} from "nsh/base";
import {
  MENU_POPUP_CLASS,
  POPUP_BACKDROP_CLASS,
  SHEET_GRABBER_CLASS,
  SheetGrabberHandle,
  effectiveReducedMotion,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
} from "./styles";

/** Props for the styled [`ContextMenu`] wrapping `nsh/base` `ContextMenu`. */
export interface ContextMenuProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Disables secondary click / long-press opening. */
  disabled?: boolean;
  /** Overlay presentation mode. Defaults to `"auto"` (popover on desktop, sheet on mobile). */
  presentation?: MenuPresentation;
  /** Gap between pointer and popup in points. */
  offset?: number;
  /** Safe-area margin in points. */
  margin?: number;
  /** Closes popup on outside press (default `true`). */
  closeOnPressOutside?: boolean;
  /** Shows a drag grabber when presented as a mobile sheet (default `true`). */
  grabber?: boolean;
  /** Accessible name for the sheet grabber. */
  grabberAccessibilityLabel?: string | null;
  /** Optional macOS window material props for popup surface. */
  popupMacos?: MacOSProps;
  /** Optional Windows Acrylic backdrop props for popup surface. */
  popupWindows?: WindowsProps;
  /** Optional system menu items on iOS and Android. */
  items?: MenuButtonItem[];
  /** Optional title shown above system menu items on iOS and Android. */
  title?: string | null;
  /** Optional iOS lift preview when `items` is provided. */
  preview?: JSX.Element;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Additional classes for the popup or sheet container. */
  popupClass?: string | null;
  /** Target element whose right-click / long-press / Shift+F10 opens the menu. */
  trigger?: JSX.Element;
  /** Optional pinned title/header rendered above drawn menu items (not used by system `items`). */
  header?: JSX.Element;
  /** Drawn menu items (`MenuItem`, `MenuSeparator`, `Submenu`). */
  children?: JSX.Element;
  /** Fired when open state changes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired when the popup or sheet finishes opening. */
  onOpen?: () => void;
  /** Fired when the popup or sheet finishes closing. */
  onClose?: () => void;
  /** Fired when dismissed without selecting. */
  onCancel?: () => void;
  /** Fired after popup placement is computed. */
  onPosition?: (event: { placement: Placement; bounds: Bounds; available: Size }) => void;
  /** Fired on iOS/Android when a system menu `items` entry is chosen. */
  onSelect?: (event: { id: string }) => void;
  /** Fired on iOS when the preview is pressed. */
  onPreviewPress?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `ContextMenu` supporting pointer/touch/keyboard
 * activation (`Shift+F10` / Menu key), native popup transitions, mobile sheet
 * grabber styling, and reduced-motion fallback.
 */
export function ContextMenu(props: ContextMenuProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  return (
    <BaseContextMenu
      testID={props.testID}
      open={props.open}
      disabled={props.disabled}
      presentation={props.presentation ?? "auto"}
      offset={props.offset}
      margin={props.margin}
      closeOnPressOutside={props.closeOnPressOutside}
      grabber={props.grabber ?? true}
      grabberClass={SHEET_GRABBER_CLASS}
      grabberContent={<SheetGrabberHandle />}
      grabberAccessibilityLabel={props.grabberAccessibilityLabel}
      popupClass={`${MENU_POPUP_CLASS} ${props.popupClass ?? ""}`}
      popupStyle={popupTransitionStyle(reduced())}
      popupStartingClass={popupStartingClass(reduced())}
      popupEndingClass={popupEndingClass(reduced())}
      popupMacos={props.popupMacos}
      popupWindows={props.popupWindows}
      backdropClass={POPUP_BACKDROP_CLASS}
      items={props.items}
      title={props.title}
      preview={props.preview}
      class={props.class}
      header={props.header}
      trigger={props.trigger}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      onPosition={props.onPosition}
      onSelect={props.onSelect}
      onPreviewPress={props.onPreviewPress}
    >
      {props.children}
    </BaseContextMenu>
  );
}
