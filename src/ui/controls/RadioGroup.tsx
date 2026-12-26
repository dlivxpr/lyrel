import { context, Text, View, type Edges, type JSX, type ViewRef } from "nsh";
import { Radio as BaseRadio, RadioGroup as BaseRadioGroup, type Axis } from "nsh/base";
import { currentDensity } from "../density";
import { FieldContext } from "./Field";
import {
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

interface RadioGroupContextValue {
  hasValue: () => boolean;
  getValue: () => string | null | undefined;
  select: (value: string) => void;
  invalid: () => boolean;
  disabled: () => boolean;
  size: () => ControlSize;
}

const RadioGroupContext = context<RadioGroupContextValue | null>(null);

/** Props for the styled [`RadioGroup`] wrapping `nsh/base` `RadioGroup`. */
export interface RadioGroupProps {
  /** Group-level selected value (optional; per-item `checked` also supported). */
  value?: string | null;
  /** Layout and arrow-key direction. Defaults to `"vertical"`. */
  axis?: Axis | null;
  /** Marks all radios as invalid. */
  invalid?: boolean;
  /** Disables all radios inside the group. */
  disabled?: boolean;
  /** Density-aware text/row sizing inherited by child radios. */
  size?: ControlSize;
  /** Accessible name for the radio group set. */
  accessibilityLabel?: string;
  /** Describing element reference (help text or inline error). */
  accessibilityDescribedBy?: ViewRef | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`Radio`] elements. */
  children?: JSX.Element;
  /** Fired when a radio option is selected via group-level control. */
  onChange?: (event: { value: string }) => void;
}

/**
 * Styled wrapper around `nsh/base` `RadioGroup` adding ergonomic optional
 * group-level `value` / `onChange({ value })` coordination via context while
 * preserving per-item `checked` / `onChange` compatibility.
 */
export function RadioGroup(props: RadioGroupProps): JSX.Element {
  const field = FieldContext();
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const size = () => props.size ?? "md";
  const axis = () => props.axis ?? "vertical";
  const layoutClass = () =>
    axis() === "horizontal" ? "flex-row flex-wrap items-center gap-4" : "flex-col gap-2";

  const ctx: RadioGroupContextValue = {
    hasValue: () => props.value !== undefined,
    getValue: () => props.value,
    select: (next) => props.onChange?.({ value: next }),
    invalid: isInvalid,
    disabled: isDisabled,
    size,
  };

  return (
    <RadioGroupContext.Provider value={ctx}>
      <BaseRadioGroup
        testID={props.testID}
        axis={axis()}
        invalid={isInvalid()}
        accessibilityLabel={props.accessibilityLabel}
        accessibilityDescribedBy={describedBy()}
        class={`${layoutClass()} ${props.class ?? ""}`}
      >
        {props.children}
      </BaseRadioGroup>
    </RadioGroupContext.Provider>
  );
}

/** Props for an individual [`Radio`] option wrapping `nsh/base` `Radio`. */
export interface RadioProps {
  /** Option value used with group-level [`RadioGroup`] `value` / `onChange`. */
  value?: string;
  /** Explicit per-item checked state (overrides group context when provided). */
  checked?: boolean;
  /** Disables this option. */
  disabled?: boolean;
  /** Marks this option as invalid. */
  invalid?: boolean;
  /** Density-aware text/row sizing. */
  size?: ControlSize;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Label content rendered after the radio indicator. */
  children?: JSX.Element;
  /** Fired when an unchecked radio is selected. */
  onChange?: (event: { checked: boolean }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Radio` with outer ring and inner dot
 * driven natively via `group-checked:`.
 */
export function Radio(props: RadioProps): JSX.Element {
  const group = RadioGroupContext();
  const isChecked = () => {
    if (props.checked !== undefined) return props.checked;
    if (group?.hasValue() && props.value !== undefined) {
      return group.getValue() === props.value;
    }
    return false;
  };
  const isDisabled = () => Boolean(props.disabled || group?.disabled());
  const isInvalid = () => Boolean(props.invalid || group?.invalid());
  const size = () => props.size ?? group?.size() ?? "md";
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const ringClass = () =>
    isInvalid()
      ? "h-4 w-4 shrink-0 items-center justify-center rounded-full border border-destructive bg-background ring-2 ring-destructive group-checked:border-primary group-disabled:opacity-50"
      : "h-4 w-4 shrink-0 items-center justify-center rounded-full border border-input bg-background group-checked:border-primary group-disabled:opacity-50";

  const minHeight = () =>
    currentDensity().family === "mobile"
      ? currentDensity().minTouchTarget
      : currentDensity().buttons.sm;

  return (
    <BaseRadio
      testID={props.testID}
      checked={isChecked()}
      disabled={isDisabled()}
      invalid={isInvalid()}
      accessibilityLabel={props.accessibilityLabel}
      hitSlop={props.hitSlop}
      onChange={(event) => {
        if (event.checked && props.value !== undefined && group) {
          group.select(props.value);
        }
        props.onChange?.(event);
      }}
      class={`group flex-row items-center gap-2 rounded-(--radius) focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${props.class ?? ""}`}
      style={{ minHeight: minHeight() }}
    >
      <View
        class={ringClass()}
        style={controlTransitionStyle(reduced(), "border-color", "fast")}
      >
        <View
          class="h-2 w-2 rounded-full bg-primary opacity-0 group-checked:opacity-100"
          style={controlTransitionStyle(reduced(), "opacity, transform", "fast")}
        />
      </View>
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text class={`${controlTextSizeClass(size())} text-foreground`}>
            {String(props.children)}
          </Text>
        ) : (
          props.children
        )
      }
    </BaseRadio>
  );
}
