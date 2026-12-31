import { Text, View, type AccessibilityRole, type Bounds, type JSX, type MacOSProps, type Size, type WindowsProps } from "nsh";
import {
  Menu as BaseMenu,
  MenuItem as BaseMenuItem,
  MenuSeparator as BaseMenuSeparator,
  type Align,
  type MenuPresentation,
  type OpenChangeReason,
  type Placement,
} from "nsh/base";
import { currentDensity } from "../density";
import { Icon, type IconName } from "../icons";
import { controlTextSizeClass } from "../controls/styles";
import {
  MENU_ITEM_CLASS,
  MENU_POPUP_CLASS,
  MENU_SEPARATOR_CLASS,
  POPUP_BACKDROP_CLASS,
  SHEET_GRABBER_CLASS,
  SheetGrabberHandle,
  controlTransitionStyle,
  effectiveReducedMotion,
  popupEndingClass,
  popupStartingClass,
  popupTransitionStyle,
} from "./styles";

/** Props for the styled [`Menu`] wrapping `nsh/base` `Menu`. */
export interface MenuProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Overlay presentation mode. Defaults to `"auto"` (popover on desktop, sheet on mobile). */
  presentation?: MenuPresentation;
  /** Preferred popup placement side. Defaults to `"bottom"`. */
  placement?: Placement;
  /** Preferred popup alignment along trigger edge. Defaults to `"start"`. */
  align?: Align;
  /** Gap between trigger and popup in points. */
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
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Additional classes for the popup or sheet container. */
  popupClass?: string | null;
  /** Element that opens the menu when pressed. */
  trigger?: JSX.Element;
  /** Optional pinned title/header rendered above menu items in popup and sheet presentations. */
  header?: JSX.Element;
  /** Menu items (`MenuItem`, `MenuSeparator`, `Submenu`). */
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
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Menu` with native popup enter/exit
 * transitions, mobile sheet grabber styling, and reduced-motion fallback.
 */
export function Menu(props: MenuProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  return (
    <BaseMenu
      testID={props.testID}
      open={props.open}
      defaultOpen={props.defaultOpen}
      presentation={props.presentation ?? "auto"}
      placement={props.placement}
      align={props.align}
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
      class={props.class}
      header={props.header}
      trigger={props.trigger}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
      onCancel={props.onCancel}
      onPosition={props.onPosition}
    >
      {props.children}
    </BaseMenu>
  );
}

/** Props for a single [`MenuItem`] wrapping `nsh/base` `MenuItem`. */
export interface MenuItemProps {
  /** Disables selection and keyboard focus on this item. */
  disabled?: boolean;
  /** Styles the item as a destructive action (`data-destructive:`). */
  destructive?: boolean;
  /** Optional checked state (`menuitemcheckbox` / `menuitemradio`). */
  checked?: boolean | null;
  /** Override ARIA role (`"menuitem"` | `"menuitemcheckbox"` | `"menuitemradio"`). */
  role?: AccessibilityRole | null;
  /** Closes the parent menu after selecting (default `true`). */
  closeOnSelect?: boolean;
  /** Optional leading Lucide icon name. */
  icon?: IconName;
  /** Optional trailing shortcut label hint. */
  shortcut?: string;
  /** Custom check indicator content for checkable items. */
  indicator?: JSX.Element;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string | null;
  /** Extra description read after the label by screen readers. */
  accessibilityDescription?: string | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Item label or custom row content. */
  children?: JSX.Element;
  /** Fired when chosen by click, tap, Return, or Space. */
  onSelect?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `MenuItem` supporting destructive role
 * styling, checkable indicators via Lucide icons, and density-aware row height.
 */
export function MenuItem(props: MenuItemProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const isCheckable = () => props.checked !== undefined && props.checked !== null;
  const minHeight = () => currentDensity().rows.compact;

  const defaultIndicator = (
    <View class="opacity-0 group-checked:opacity-100">
      <Icon name="check" size="sm" tone="primary" />
    </View>
  );

  return (
    <BaseMenuItem
      testID={props.testID}
      disabled={props.disabled}
      destructive={props.destructive}
      checked={props.checked}
      role={props.role}
      closeOnSelect={props.closeOnSelect}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescription={props.accessibilityDescription}
      indicatorClass={isCheckable() ? "h-4 w-4 shrink-0 items-center justify-center" : undefined}
      indicator={isCheckable() ? (props.indicator ?? defaultIndicator) : undefined}
      onSelect={props.onSelect}
      class={`${MENU_ITEM_CLASS} ${props.class ?? ""}`}
      style={{
        minHeight: minHeight(),
        ...controlTransitionStyle(reduced(), "background-color, opacity", "fast"),
      }}
    >
      {() => (
        <View class="flex-1 flex-row items-center justify-between gap-3">
          <View class="flex-1 flex-row items-center gap-2">
            {props.icon ? (
              <Icon
                name={props.icon}
                size="sm"
                tone={props.destructive ? "destructive" : "muted-foreground"}
              />
            ) : null}
            {typeof props.children === "string" || typeof props.children === "number" ? (
              <Text
                class={`${controlTextSizeClass("md")} text-popover-foreground group-data-destructive:text-destructive`}
              >
                {String(props.children)}
              </Text>
            ) : (
              props.children
            )}
          </View>
          {props.shortcut ? (
            <Text class="text-xs text-muted-foreground tabular-nums">{props.shortcut}</Text>
          ) : null}
        </View>
      )}
    </BaseMenuItem>
  );
}

/** Props for [`MenuSeparator`] wrapping `nsh/base` `MenuSeparator`. */
export interface MenuSeparatorProps {
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

/** Styled 1:1 divider rule between groups of menu items. */
export function MenuSeparator(props: MenuSeparatorProps): JSX.Element {
  return (
    <BaseMenuSeparator
      testID={props.testID}
      class={`${MENU_SEPARATOR_CLASS} ${props.class ?? ""}`}
    />
  );
}
