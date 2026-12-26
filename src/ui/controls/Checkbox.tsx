import { Text, type Edges, type JSX, type ViewRef } from "nsh";
import { Checkbox as BaseCheckbox } from "nsh/base";
import { currentDensity } from "../density";
import { Icon } from "../icons";
import { FieldContext } from "./Field";
import {
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

/** Props for the styled [`Checkbox`] wrapping `nsh/base` `Checkbox`. */
export interface CheckboxProps {
  /** Checked state (controlled). */
  checked?: boolean;
  /** Mixed / indeterminate state (overrides `checked` visually and for screen readers). */
  indeterminate?: boolean;
  /** Disables interaction and applies disabled styling. */
  disabled?: boolean;
  /** Marks the checkbox as invalid. */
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
  /** Label content rendered after the box indicator. */
  children?: JSX.Element;
  /** Fired on toggle with requested next `checked` value. */
  onChange?: (event: { checked: boolean }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Checkbox`. Renders Lucide `check` / `minus`
 * inside the styled indicator box with semantic tokens and accessible states.
 */
export function Checkbox(props: CheckboxProps): JSX.Element {
  const field = FieldContext();
  const size = () => props.size ?? "md";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const indicatorBoxClass = () =>
    isInvalid()
      ? "h-4 w-4 shrink-0 items-center justify-center rounded-sm border border-destructive bg-background ring-2 ring-destructive checked:border-primary checked:bg-primary indeterminate:border-primary indeterminate:bg-primary disabled:opacity-50"
      : "h-4 w-4 shrink-0 items-center justify-center rounded-sm border border-input bg-background checked:border-primary checked:bg-primary indeterminate:border-primary indeterminate:bg-primary disabled:opacity-50";

  const minHeight = () =>
    currentDensity().family === "mobile"
      ? currentDensity().minTouchTarget
      : currentDensity().buttons.sm;

  return (
    <BaseCheckbox
      testID={props.testID}
      checked={props.checked}
      indeterminate={props.indeterminate}
      disabled={isDisabled()}
      invalid={isInvalid()}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityHint={props.accessibilityHint}
      accessibilityDescribedBy={describedBy()}
      hitSlop={props.hitSlop}
      onChange={props.onChange}
      class={`flex-row items-center gap-2 rounded-(--radius) focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${props.class ?? ""}`}
      style={{ minHeight: minHeight() }}
      indicatorClass={indicatorBoxClass()}
      indicatorStyle={controlTransitionStyle(reduced(), "background-color, border-color", "fast")}
      indicator={() =>
        props.indeterminate ? (
          <Icon name="minus" size="sm" tone="primary-foreground" />
        ) : props.checked ? (
          <Icon name="check" size="sm" tone="primary-foreground" />
        ) : null
      }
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
    </BaseCheckbox>
  );
}
