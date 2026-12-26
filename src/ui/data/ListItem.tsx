import { signal, Text, View, type JSX } from "nsh";
import { Button as BaseButton } from "nsh/base";
import { currentDensity } from "../density";
import {
  controlActiveScaleStyle,
  controlTransitionStyle,
  effectiveReducedMotion,
} from "../controls/styles";

/** Props for the density-aware interactive [`ListItem`] row. */
export interface ListItemProps {
  /** Primary row label. */
  title: string;
  /** Optional secondary description line. */
  description?: string;
  /** Marks the row as persistently selected. */
  selected?: boolean;
  /** Disables row interaction and dims its content. */
  disabled?: boolean;
  /** Optional leading slot (icon, avatar, status dot). */
  leading?: JSX.Element;
  /** Optional always-visible trailing metadata (badge, timestamp, shortcut). */
  trailing?: JSX.Element;
  /** Optional secondary row actions revealed on hover/focus (or always on touch / `revealsWithoutHover`). */
  actions?: JSX.Element;
  /** Forces trailing `actions` to stay visible without pointer hover. Defaults to `!currentDensity().supportsHover`. */
  revealsWithoutHover?: boolean;
  /** Accessible name overriding `title` when needed. */
  accessibilityLabel?: string;
  /** Optional assistive hint describing row activation. */
  accessibilityHint?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Fired when the row body is activated (click, tap, Enter, Space). */
  onPress?: () => void;
  /** Fired when a context menu is requested on the row. */
  onContextMenu?: (event: { pagePosition: { x: number; y: number } }) => void;
}

/**
 * Density-aware row primitive (`min-h-8` compact on Desktop, `min-h-11` touch
 * target on Mobile). Uses a semantic `nsh/base` `Button` for the row body and
 * keeps sibling trailing actions outside the button so keyboard Tab and screen
 * readers reach every control cleanly with zero nested buttons.
 */
export function ListItem(props: ListItemProps): JSX.Element {
  const hovered = signal(false);
  const focusWithin = signal(false);
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const density = () => currentDensity();
  const alwaysReveal = () =>
    props.revealsWithoutHover ?? !density().supportsHover;
  const actionsVisible = () =>
    alwaysReveal() || hovered() || focusWithin() || Boolean(props.selected);

  const containerSurfaceClass = () =>
    props.selected
      ? "bg-accent text-accent-foreground"
      : props.disabled
        ? "bg-transparent opacity-50"
        : "bg-transparent hover:bg-muted/70";

  return (
    <View
      testID={props.testID}
      onMouseEnter={() => hovered.set(true)}
      onMouseLeave={() => hovered.set(false)}
      onFocusIn={() => focusWithin.set(true)}
      onFocusOut={() => focusWithin.set(false)}
      onContextMenu={props.onContextMenu}
      class={`group flex-row items-center gap-2 rounded-(--radius) px-2 ${density().rowMinHeightClass} ${containerSurfaceClass()} ${props.class ?? ""}`}
      style={{
        minHeight: density().rows.default,
        ...controlTransitionStyle(reduced(), "background-color, opacity", "fast"),
      }}
    >
      <BaseButton
        testID={props.testID ? `${props.testID}-trigger` : undefined}
        disabled={props.disabled}
        selected={props.selected}
        accessibilityLabel={props.accessibilityLabel ?? props.title}
        accessibilityHint={props.accessibilityHint}
        onPress={props.onPress}
        class="flex-1 flex-row items-center gap-2.5 rounded-(--radius) py-1.5 text-left focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-100"
        style={controlTransitionStyle(reduced(), "transform, opacity", "fast")}
        activeStyle={controlActiveScaleStyle(reduced())}
      >
        {() => (props.leading ? <View class="shrink-0 items-center justify-center">{props.leading}</View> : null)}
        <View class="min-w-0 flex-1 gap-0.5">
          <Text
            class={
              density().family === "mobile"
                ? props.selected
                  ? "text-base font-medium text-accent-foreground"
                  : "text-base font-normal text-foreground"
                : props.selected
                  ? "text-sm font-medium text-accent-foreground"
                  : "text-sm font-normal text-foreground"
            }
          >
            {props.title}
          </Text>
          {() =>
            props.description ? (
              <Text class="text-xs text-muted-foreground">{props.description}</Text>
            ) : null
          }
        </View>
        {() => (props.trailing ? <View class="shrink-0 flex-row items-center gap-1">{props.trailing}</View> : null)}
      </BaseButton>

      {() =>
        props.actions ? (
          <View
            testID={props.testID ? `${props.testID}-actions` : undefined}
            class={`shrink-0 flex-row items-center gap-1 ${actionsVisible() ? "opacity-100" : "opacity-0 focus-within:opacity-100"}`}
            style={controlTransitionStyle(reduced(), "opacity", "fast")}
          >
            {props.actions}
          </View>
        ) : null
      }
    </View>
  );
}
