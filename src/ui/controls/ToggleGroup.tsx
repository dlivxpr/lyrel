import { context, Text, type Edges, type JSX } from "nsh";
import { Toggle as BaseToggle, ToggleGroup as BaseToggleGroup, type Axis } from "nsh/base";
import {
  controlActiveScaleStyle,
  controlHeight,
  controlPaddingXClass,
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

interface ToggleGroupContextValue {
  hasValue: () => boolean;
  isPressed: (value: string) => boolean;
  toggle: (value: string, nextPressed: boolean) => void;
  disabled: () => boolean;
  size: () => ControlSize;
}

const ToggleGroupContext = context<ToggleGroupContextValue | null>(null);

interface ToggleGroupBaseProps {
  /** Layout and arrow-key direction. Defaults to `"horizontal"`. */
  axis?: Axis | null;
  /** Disables every toggle in the group. */
  disabled?: boolean;
  /** Density-aware frame sizing inherited by child toggles. */
  size?: ControlSize;
  /** Accessible name for the group. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`Toggle`] elements. */
  children?: JSX.Element;
}

/** Props for [`ToggleGroup`] supporting both single-selection and multiple-selection modes. */
export type ToggleGroupProps = ToggleGroupBaseProps &
  (
    | {
        /** Allows toggling multiple items simultaneously. */
        multiple: true;
        /** Selected item values (controlled). */
        value?: readonly string[] | null;
        /** Fired with the updated list of selected values. */
        onChange?: (event: { value: string[] }) => void;
      }
    | {
        /** Single-selection mode (default). */
        multiple?: false;
        /** Selected item value (controlled). */
        value?: string | null;
        /** Fired with the newly selected value. */
        onChange?: (event: { value: string }) => void;
      }
  );

/**
 * Styled wrapper around `nsh/base` `ToggleGroup` providing ergonomic optional
 * group-level `value` / `onChange({ value })` control in single or multiple mode
 * while preserving per-item `pressed` / `onChange` compatibility.
 */
export function ToggleGroup(props: ToggleGroupProps): JSX.Element {
  const axis = () => props.axis ?? "horizontal";
  const size = () => props.size ?? "md";
  const layoutClass = () =>
    axis() === "vertical"
      ? "flex-col gap-0.5 rounded-(--radius) border border-border bg-muted p-0.5"
      : "flex-row flex-wrap items-center gap-0.5 rounded-(--radius) border border-border bg-muted p-0.5";

  const ctx: ToggleGroupContextValue = {
    hasValue: () => props.value !== undefined,
    isPressed: (itemValue) => {
      if (props.multiple) {
        return Array.isArray(props.value) && props.value.includes(itemValue);
      }
      return props.value === itemValue;
    },
    toggle: (itemValue, nextPressed) => {
      if (props.multiple) {
        const current = Array.isArray(props.value) ? [...props.value] : [];
        const updated = nextPressed
          ? current.includes(itemValue)
            ? current
            : [...current, itemValue]
          : current.filter((v) => v !== itemValue);
        props.onChange?.({ value: updated });
        return;
      }
      if (nextPressed) {
        props.onChange?.({ value: itemValue });
      }
    },
    disabled: () => Boolean(props.disabled),
    size,
  };

  return (
    <ToggleGroupContext.Provider value={ctx}>
      <BaseToggleGroup
        testID={props.testID}
        accessibilityLabel={props.accessibilityLabel}
        axis={axis()}
        disabled={props.disabled}
        class={`${layoutClass()} ${props.class ?? ""}`}
      >
        {props.children}
      </BaseToggleGroup>
    </ToggleGroupContext.Provider>
  );
}

/** Props for an individual [`Toggle`] wrapping `nsh/base` `Toggle`. */
export interface ToggleProps {
  /** Item value used with group-level [`ToggleGroup`] `value` / `onChange`. */
  value?: string;
  /** Explicit per-item pressed state (overrides group context when provided). */
  pressed?: boolean;
  /** Disables this toggle. */
  disabled?: boolean;
  /** Density-aware frame size. */
  size?: ControlSize;
  /** Optional minimum height override (used by segmented track items). */
  minHeight?: number;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Tooltip shown on pointer hover or keyboard focus. */
  tooltip?: JSX.Element;
  /** Optional layout-only classes. */
  class?: string;
  /** Optional `aria-pressed:*` state classes overriding default Toggle pressed styling. */
  pressedClass?: string;
  /** Content inside the toggle. */
  children?: JSX.Element;
  /** Fired when toggled with requested next `pressed` state. */
  onChange?: (event: { pressed: boolean }) => void;
  /** Fired when press begins. */
  onPressDown?: () => void;
  /** Fired when press ends or cancels. */
  onPressUp?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Toggle` using `aria-pressed:` and
 * `group-aria-pressed:` states with semantic tokens and press motion.
 */
export function Toggle(props: ToggleProps): JSX.Element {
  const group = ToggleGroupContext();
  const isPressed = () => {
    if (props.pressed !== undefined) return props.pressed;
    if (group?.hasValue() && props.value !== undefined) {
      return group.isPressed(props.value);
    }
    return false;
  };
  const isDisabled = () => Boolean(props.disabled || group?.disabled());
  const size = () => props.size ?? group?.size() ?? "md";
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const pressedClasses = () =>
    props.pressedClass ??
    "aria-pressed:border-border aria-pressed:bg-background aria-pressed:shadow-xs";

  return (
    <BaseToggle
      testID={props.testID}
      pressed={isPressed()}
      disabled={isDisabled()}
      accessibilityLabel={props.accessibilityLabel}
      tooltip={props.tooltip}
      hitSlop={props.hitSlop}
      onChange={(event) => {
        if (props.value !== undefined && group) {
          group.toggle(props.value, event.pressed);
        }
        props.onChange?.(event);
      }}
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      class={`group flex-row items-center justify-center gap-1.5 rounded-(--radius) border border-transparent bg-transparent hover:bg-accent focus-visible:ring-2 focus-visible:ring-ring ${pressedClasses()} disabled:opacity-50 ${controlPaddingXClass(size())} ${props.class ?? ""}`}
      style={{
        minHeight: props.minHeight ?? controlHeight(size()),
        ...controlTransitionStyle(reduced(), "background-color, border-color, transform, opacity", "fast"),
      }}
      activeStyle={controlActiveScaleStyle(reduced())}
    >
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text
            class={`${controlTextSizeClass(size())} font-medium text-muted-foreground group-aria-pressed:text-foreground`}
          >
            {String(props.children)}
          </Text>
        ) : (
          props.children
        )
      }
    </BaseToggle>
  );
}
