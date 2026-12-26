import { Text, View, type JSX } from "nsh";
import { Submenu as BaseSubmenu, type OpenChangeReason } from "nsh/base";
import { currentDensity } from "../density";
import { Icon } from "../icons";
import { controlTextSizeClass } from "../controls/styles";
import { MENU_ITEM_CLASS, MENU_SEPARATOR_CLASS } from "./styles";

/** Props for the styled [`Submenu`] wrapping `nsh/base` `Submenu`. */
export interface SubmenuProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Disables opening this submenu. */
  disabled?: boolean;
  /** Gap between parent menu and cascading popup in points. */
  offset?: number;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Trigger element (or plain string rendered with trailing chevron). */
  trigger?: JSX.Element;
  /** Optional phone sheet back row label when custom `back` JSX is omitted. */
  backLabel?: string;
  /** Custom back row rendered above submenu items in phone sheet presentation. */
  back?: JSX.Element;
  /** Nested menu items (`MenuItem`, `MenuSeparator`, nested `Submenu`). */
  children?: JSX.Element;
  /** Fired when submenu opens or closes with reason. */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Submenu` (cascades beside its trigger
 * on desktop, replaces the sheet level with a styled `back` row on mobile).
 * Never fakes nested menus with manual views.
 */
export function Submenu(props: SubmenuProps): JSX.Element {
  const minHeight = () => currentDensity().rows.compact;

  const renderTrigger = () => {
    if (typeof props.trigger === "string" || typeof props.trigger === "number") {
      return (
        <View
          class={MENU_ITEM_CLASS}
          style={{ minHeight: minHeight() }}
        >
          <Text class={`flex-1 ${controlTextSizeClass("md")} text-popover-foreground`}>
            {String(props.trigger)}
          </Text>
          <Icon name="chevron-right" size="sm" tone="muted-foreground" />
        </View>
      );
    }
    return props.trigger;
  };

  const renderBack = () => {
    if (props.back !== undefined) return props.back;
    if (props.backLabel === undefined) return undefined;
    return (
      <View>
        <View
          class={MENU_ITEM_CLASS}
          style={{ minHeight: minHeight() }}
        >
          <Icon name="chevron-left" size="sm" tone="muted-foreground" />
          <Text class={`${controlTextSizeClass("md")} font-medium text-popover-foreground`}>
            {props.backLabel}
          </Text>
        </View>
        <View class={MENU_SEPARATOR_CLASS} />
      </View>
    );
  };

  return (
    <BaseSubmenu
      testID={props.testID}
      open={props.open}
      disabled={props.disabled}
      offset={props.offset}
      class={props.class}
      trigger={renderTrigger()}
      back={renderBack()}
      onOpenChange={props.onOpenChange}
    >
      {props.children}
    </BaseSubmenu>
  );
}
