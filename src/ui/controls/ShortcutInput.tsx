import type { JSX } from "nsh";
import { ShortcutInput as BaseShortcutInput } from "nsh/base";
import { FieldContext } from "./Field";
import {
  controlHeight,
  controlPaddingXClass,
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

/** Props for the styled [`ShortcutInput`] wrapping `nsh/base` `ShortcutInput`. */
export interface ShortcutInputProps {
  /** Controlled keystroke string in `nsh/keymap` format (e.g. `"ctrl+shift+p"`). */
  value?: string | null;
  /** Initial uncontrolled keystroke string. */
  defaultValue?: string | null;
  /** Placeholder text when no shortcut is recorded. */
  placeholder?: string;
  /** Disables focus and recording. */
  disabled?: boolean;
  /** Marks the shortcut input as invalid. */
  invalid?: boolean;
  /** Density-aware frame size. Defaults to `"md"`. */
  size?: ControlSize;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name describing the command bound to this shortcut. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Fired when a shortcut is recorded or cleared (`""`). */
  onChange?: (event: { value: string }) => void;
  /** Fired when recording starts on focus. */
  onFocus?: () => void;
  /** Fired when recording stops on blur. */
  onBlur?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `ShortcutInput` for recording keyboard
 * shortcuts using monospace figures, semantic tokens, and clear focus states.
 */
export function ShortcutInput(props: ShortcutInputProps): JSX.Element {
  const field = FieldContext();
  const size = () => props.size ?? "md";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const borderClass = () =>
    isInvalid()
      ? "border-destructive focus:border-destructive focus:ring-2 focus:ring-destructive"
      : "border-input focus:border-ring focus:ring-2 focus:ring-ring";

  return (
    <BaseShortcutInput
      testID={props.testID}
      value={props.value}
      defaultValue={props.defaultValue}
      placeholder={props.placeholder}
      disabled={isDisabled()}
      accessibilityLabel={props.accessibilityLabel}
      onChange={props.onChange}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
      class={`flex-row items-center justify-center rounded-(--radius) border bg-background font-mono text-foreground data-empty:text-muted-foreground hover:bg-accent/40 disabled:opacity-50 ${controlTextSizeClass(size())} ${controlPaddingXClass(size())} ${borderClass()} ${props.class ?? ""}`}
      style={{
        minHeight: controlHeight(size()),
        ...controlTransitionStyle(reduced(), "border-color, background-color, opacity", "fast"),
      }}
    />
  );
}
