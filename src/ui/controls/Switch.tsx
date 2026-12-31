import { Text, View, type Edges, type JSX, type ViewRef } from "nsh";
import { Switch as BaseSwitch } from "nsh/base";
import { currentDensity } from "../density";
import { FieldContext } from "./Field";
import {
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

/** Props for the styled [`Switch`] wrapping `nsh/base` `Switch`. */
export interface SwitchProps {
  /** On/off state (controlled). */
  checked?: boolean | null;
  /** Disables interaction and applies disabled styling. */
  disabled?: boolean;
  /** Marks the switch as invalid (error ring + `aria-invalid`). */
  invalid?: boolean;
  /** Density-aware text/row sizing. Defaults to `"md"`. */
  size?: ControlSize;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string;
  /** Optional assistive hint describing activation. */
  accessibilityHint?: string;
  /** Describing element reference (help text or inline error). */
  accessibilityDescribedBy?: ViewRef | null;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Label content rendered after the switch track. */
  children?: JSX.Element;
  /** Fired on toggle with requested next `checked` value. */
  onChange?: (event: { checked: boolean }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Switch`.
 * Always styles both `trackClass` and `thumbClass` (otherwise invisible in NSH)
 * with native thumb translation honoring `reduceMotion`.
 */
export function Switch(props: SwitchProps): JSX.Element {
  const field = FieldContext();
  const size = () => props.size ?? "md";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const isUnknown = () => props.checked === null;

  const isMobile = () => currentDensity().family === "mobile";
  const trackClass = () =>
    isInvalid()
      ? "shrink-0 justify-center rounded-full bg-surface-3 p-0.5 ring-2 ring-destructive checked:bg-brand-accent hover:opacity-90 disabled:opacity-50"
      : `shrink-0 justify-center rounded-full bg-surface-3 p-0.5 checked:bg-brand-accent hover:opacity-90 disabled:opacity-50 ${isUnknown() ? "bg-muted" : ""}`;
  const trackStyle = () => ({
    width: isMobile() ? 44 : 34,
    height: isMobile() ? 26 : 20,
  });

  const thumbSize = () => (isMobile() ? 22 : 16);
  const thumbTravel = () => (isMobile() ? 18 : 14);
  const thumbClass = () =>
    isMobile()
      ? "rounded-full bg-white shadow-sm translate-x-0 checked:translate-x-[18px]"
      : "rounded-full bg-white shadow-sm translate-x-0 checked:translate-x-3.5";

  const minHeight = () =>
    currentDensity().family === "mobile"
      ? currentDensity().minTouchTarget
      : currentDensity().buttons.sm;

  if (props.checked === null) {
    return (
      <View
        testID={props.testID}
        class={props.class}
        style={{ width: trackStyle().width, minHeight: trackStyle().height }}
      />
    );
  }

  return (
    <BaseSwitch
      testID={props.testID}
      checked={props.checked}
      disabled={isDisabled()}
      invalid={isInvalid()}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityHint={props.accessibilityHint}
      accessibilityDescribedBy={describedBy()}
      hitSlop={props.hitSlop}
      onChange={props.onChange}
      class={`flex-row items-center gap-2 rounded-(--radius) focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${props.class ?? ""}`}
      style={{ minHeight: minHeight() }}
      trackClass={trackClass()}
      trackStyle={[trackStyle(), controlTransitionStyle(reduced(), "background-color, opacity", "fast")]}
      thumbClass={thumbClass()}
      thumbStyle={[
        { width: thumbSize(), height: thumbSize() },
        controlTransitionStyle(reduced(), "transform, background-color", "normal"),
      ]}
    >
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text class={`${controlTextSizeClass(size())} text-foreground`}>
            {String(props.children)}
          </Text>
        ) : (
          props.children
        )
      }
    </BaseSwitch>
  );
}
