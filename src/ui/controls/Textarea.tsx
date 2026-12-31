import type { JSX } from "nsh";
import { currentDensity } from "../density";
import { Input, type InputProps } from "./Input";

/** Props for the multiline [`Textarea`] composite built on [`Input`]. */
export interface TextareaProps extends Omit<InputProps, "multiline" | "masked" | "minHeight"> {
  /** Visible line estimate used to derive the minimum height. Defaults to `3`. */
  rows?: number;
}

/**
 * Semantic multiline text input composite built on [`Input`] (`multiline={true}`).
 * Inherits full semantic token styling, `readonly`, `invalid`, `disabled`, and [`Field`] integration.
 */
export function Textarea(props: TextareaProps): JSX.Element {
  const minHeight = () => {
    const rows = Math.max(2, props.rows ?? 3);
    const lineHeight = currentDensity().family === "mobile" ? 24 : 20;
    return rows * lineHeight + 16;
  };

  return (
    <Input
      ref={props.ref}
      testID={props.testID}
      value={props.value}
      defaultValue={props.defaultValue}
      placeholder={props.placeholder}
      size={props.size}
      readonly={props.readonly}
      invalid={props.invalid}
      disabled={props.disabled}
      multiline
      minHeight={minHeight()}
      maxLength={props.maxLength}
      autoFocus={props.autoFocus}
      keyboardType={props.keyboardType}
      autoCapitalize={props.autoCapitalize}
      autoCorrect={props.autoCorrect}
      spellCheck={props.spellCheck}
      submitBehavior={props.submitBehavior ?? "newline"}
      reducedMotion={props.reducedMotion}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescribedBy={props.accessibilityDescribedBy}
      class={props.class}
      onChange={props.onChange}
      onSubmit={props.onSubmit}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
    />
  );
}
