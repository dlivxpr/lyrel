import {
  token,
  type AutoCapitalize,
  type AutoComplete,
  type InputRef,
  type JSX,
  type KeyboardType,
  type ReturnKeyType,
  type SubmitBehavior,
  type TextContentType,
  type ViewRef,
} from "nsh";
import { Input as BaseInput } from "nsh/base";
import { FieldContext } from "./Field";
import {
  controlHeight,
  controlPaddingXClass,
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

/** Props for the styled [`Input`] wrapping `nsh/base` `Input`. */
export interface InputProps {
  /** Controlled text value. */
  value?: string;
  /** Initial uncontrolled text value. */
  defaultValue?: string;
  /** Placeholder shown while empty. */
  placeholder?: string;
  /** Density-aware frame size. Defaults to `"md"`. */
  size?: ControlSize;
  /** Visual surface variant (`"default"` bordered field or `"ghost"` borderless/flat inline input). */
  variant?: "default" | "ghost";
  /** Lowercase read-only flag matching `nsh/base`. */
  readonly?: boolean;
  /** Hides entered characters (passwords / secrets). */
  masked?: boolean;
  /** Marks the input as invalid (border/ring/caret + `aria-invalid`). */
  invalid?: boolean;
  /** Disables editing and interaction. */
  disabled?: boolean;
  /** Enables multiline editing (used by [`Textarea`]). */
  multiline?: boolean;
  /** Minimum rendered height override (e.g. for multiline [`Textarea`]). */
  minHeight?: number;
  /** Maximum Unicode code points allowed. */
  maxLength?: number;
  /** Focuses automatically when mounted. */
  autoFocus?: boolean;
  /** Keyboard layout hint. */
  keyboardType?: KeyboardType;
  /** Return key label hint. */
  returnKeyType?: ReturnKeyType;
  /** Automatic capitalization mode. */
  autoCapitalize?: AutoCapitalize;
  /** Automatic correction toggle. */
  autoCorrect?: boolean;
  /** Enables or disables system spelling underline/suggestions independently of `autoCorrect`. */
  spellCheck?: boolean;
  /** Autofill content hint. */
  autoComplete?: AutoComplete | TextContentType;
  /** Behavior when Return is pressed. */
  submitBehavior?: SubmitBehavior;
  /** Optional iOS `InputAccessoryView` `nativeID` attached above the soft keyboard. */
  iosInputAccessoryViewID?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Accessible name for the input. */
  accessibilityLabel?: string;
  /** Element describing the input (helper text or error). */
  accessibilityDescribedBy?: ViewRef | null;
  /** Optional stable test identifier. */
  testID?: string;
  /** Host ref forwarding. */
  ref?: InputRef | ((node: InputRef) => void);
  /** Optional layout-only classes (width, flex, margin). */
  class?: string;
  /** Fired when text changes. */
  onChange?: (event: { value: string }) => void;
  /** Fired when Return submits. */
  onSubmit?: (event: { text: string }) => void;
  /** Fired when focus enters the input. */
  onFocus?: () => void;
  /** Fired when focus leaves the input. */
  onBlur?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Input` using semantic tokens,
 * density-aware sizing, visible focus/invalid rings, and automatic [`Field`] integration.
 */
export function Input(props: InputProps): JSX.Element {
  const field = FieldContext();
  const size = () => props.size ?? "md";
  const isGhost = () => props.variant === "ghost";
  const isInvalid = () => Boolean(props.invalid ?? field?.invalid());
  const isDisabled = () => Boolean(props.disabled ?? field?.disabled());
  const describedBy = () => props.accessibilityDescribedBy ?? field?.describedBy() ?? null;
  const reduced = () => effectiveReducedMotion(props.reducedMotion);

  const borderClass = () => {
    if (isGhost()) {
      return isInvalid() ? "border border-destructive" : "border-0";
    }
    return isInvalid()
      ? "border-destructive focus:border-destructive focus:ring-2 focus:ring-destructive"
      : "border-transparent hover:border-border-accent focus:border-border-focus focus:ring-2 focus:ring-ring";
  };

  const surfaceClass = () => {
    if (isGhost()) return "bg-transparent";
    return props.readonly ? "bg-muted" : "bg-surface-2";
  };
  const verticalClass = () => (props.multiline ? "py-2" : "py-1");
  const frameClass = () =>
    isGhost()
      ? `text-foreground disabled:opacity-50 ${controlTextSizeClass(size())} ${verticalClass()} ${surfaceClass()} ${borderClass()} ${props.class ?? ""}`
      : `rounded-(--radius) border text-foreground disabled:opacity-50 ${controlTextSizeClass(size())} ${controlPaddingXClass(size())} ${verticalClass()} ${surfaceClass()} ${borderClass()} ${props.class ?? ""}`;

  return (
    <BaseInput
      ref={props.ref}
      testID={props.testID}
      value={props.value}
      defaultValue={props.defaultValue}
      placeholder={props.placeholder}
      readonly={props.readonly}
      masked={props.masked}
      disabled={isDisabled()}
      multiline={props.multiline}
      maxLength={props.maxLength}
      autoFocus={props.autoFocus}
      keyboardType={props.keyboardType}
      returnKeyType={props.returnKeyType}
      autoCapitalize={props.autoCapitalize}
      autoCorrect={props.autoCorrect}
      spellCheck={props.spellCheck}
      autoComplete={props.autoComplete}
      submitBehavior={props.submitBehavior}
      ios={props.iosInputAccessoryViewID ? { inputAccessoryViewID: props.iosInputAccessoryViewID } : undefined}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityDescribedBy={describedBy()}
      accessibilityState={{
        disabled: isDisabled(),
        invalid: isInvalid(),
      }}
      onChange={props.onChange}
      onSubmit={props.onSubmit}
      onFocus={props.onFocus}
      onBlur={props.onBlur}
      class={frameClass()}
      style={{
        minHeight: props.minHeight ?? controlHeight(size()),
        placeholderColor: token("muted-foreground"),
        caretColor: token(isInvalid() ? "destructive" : "brand-accent"),
        ...controlTransitionStyle(reduced(), "border-color, background-color, opacity", "fast"),
      }}
    />
  );
}
