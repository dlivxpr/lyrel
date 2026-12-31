import {
  Text,
  type AccessibilityRole,
  type AccessibilityState,
  type Edges,
  type JSX,
  type ViewStyle,
} from "nsh";
import { Button as BaseButton } from "nsh/base";
import { Icon, type IconSize, type IconTone } from "../icons";
import {
  controlActiveScaleStyle,
  controlHeight,
  controlPaddingXClass,
  controlTextSizeClass,
  controlTransitionStyle,
  effectiveReducedMotion,
  type ControlSize,
} from "./styles";

/** Visual variants for [`Button`] and [`IconButton`]. */
export type ButtonVariant = "primary" | "secondary" | "outline" | "ghost" | "destructive";

/** Props for the styled [`Button`] wrapping `nsh/base` `Button`. */
export interface ButtonProps {
  /** Visual role variant. Defaults to `"secondary"`. */
  variant?: ButtonVariant;
  /** Density-aware frame size. Defaults to `"md"`. */
  size?: ControlSize;
  /** Disables interaction and applies disabled styling. */
  disabled?: boolean;
  /** Selected state (e.g. active toggle trigger). */
  selected?: boolean;
  /** Shows a loading icon and blocks presses while busy. */
  loading?: boolean;
  /** Expanded state for disclosure/popup triggers (`aria-expanded`). */
  expanded?: boolean | null;
  /** Declares that pressing opens a popup (`aria-haspopup`). */
  hasPopup?: boolean;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional trailing slot (e.g. shortcut keycap or chevron). */
  trailing?: JSX.Element;
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string;
  /** Optional assistive hint describing the action result. */
  accessibilityHint?: string;
  /** Additional accessibility state fields. */
  accessibilityState?: AccessibilityState;
  /** Accessibility role override (defaults to `"button"`). */
  role?: AccessibilityRole;
  /** Expands hit area without changing rendered bounds. */
  hitSlop?: number | Partial<Edges>;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (width, flex, margin, alignment). */
  class?: string;
  /** Optional inline layout/dimension style merged after `minHeight` and before transition invariants. */
  style?: ViewStyle;
  /** Button content (text or elements). */
  children?: JSX.Element;
  /** Fired when pressed (not fired when `disabled` or `loading`). */
  onPress?: () => void;
  /** Fired when press begins. */
  onPressDown?: () => void;
  /** Fired when press ends or cancels. */
  onPressUp?: () => void;
}

function resolveVariantClass(variant: ButtonVariant, selected: boolean): string {
  if (variant === "primary") {
    return "border border-brand-accent bg-brand-accent hover:opacity-90 active:opacity-85";
  }
  if (variant === "destructive") {
    return "border border-destructive bg-destructive hover:opacity-90 active:opacity-85";
  }
  if (variant === "secondary") {
    return selected
      ? "border border-brand-accent bg-brand-accent hover:opacity-90 active:opacity-85"
      : "border border-surface-3 bg-surface-3 hover:opacity-90 active:opacity-80";
  }
  if (variant === "outline") {
    return selected
      ? "border border-brand-accent bg-surface-hover hover:bg-surface-selected active:opacity-85"
      : "border border-border-accent bg-transparent hover:bg-surface-hover active:bg-surface-selected";
  }
  return selected
    ? "border border-transparent bg-surface-selected hover:bg-surface-hover active:opacity-85"
    : "border border-transparent bg-transparent hover:bg-surface-hover active:bg-surface-selected";
}

function resolveTextClass(variant: ButtonVariant, selected: boolean, size: ControlSize): string {
  const sizeClass = controlTextSizeClass(size);
  if (variant === "primary" || variant === "destructive") {
    return `${sizeClass} font-medium text-brand-accent-foreground`;
  }
  if (variant === "secondary" && selected) {
    return `${sizeClass} font-medium text-brand-accent-foreground`;
  }
  if (variant === "secondary") {
    return `${sizeClass} font-medium text-foreground`;
  }
  if (variant === "ghost" && !selected) {
    return `${sizeClass} font-medium text-muted-foreground hover:text-foreground`;
  }
  return `${sizeClass} font-medium text-foreground`;
}

/** Resolve semantic icon tone matching [`Button`] variant and selection state. */
export function resolveButtonIconTone(variant: ButtonVariant, selected: boolean): IconTone {
  if (variant === "primary" || variant === "destructive") return "brand-accent-foreground";
  if (variant === "secondary" && selected) return "brand-accent-foreground";
  if (variant === "secondary") return "foreground";
  if (variant === "ghost" && !selected) return "muted-foreground";
  return "foreground";
}

function resolveIconSize(size: ControlSize): IconSize {
  if (size === "lg") return "md";
  return "sm";
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Button` with semantic token variants,
 * density-aware sizing, visible focus ring, press scale, and loading gating.
 */
export function Button(props: ButtonProps): JSX.Element {
  const variant = () => props.variant ?? "secondary";
  const size = () => props.size ?? "md";
  const isDisabled = () => Boolean(props.disabled || props.loading);
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const gapClass = () => (size() === "sm" ? "gap-1.5" : "gap-2");
  const baseClass = () =>
    `flex-row items-center justify-center rounded-full focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${controlPaddingXClass(size())} ${gapClass()} ${resolveVariantClass(variant(), Boolean(props.selected))} ${props.class ?? ""}`;

  return (
    <BaseButton
      testID={props.testID}
      disabled={isDisabled()}
      selected={props.selected}
      busy={props.loading}
      expanded={props.expanded}
      hasPopup={props.hasPopup}
      role={props.role}
      accessibilityLabel={props.accessibilityLabel}
      accessibilityHint={props.accessibilityHint}
      accessibilityState={props.accessibilityState}
      hitSlop={props.hitSlop}
      onPress={props.onPress}
      onPressDown={props.onPressDown}
      onPressUp={props.onPressUp}
      class={baseClass()}
      style={{
        minHeight: controlHeight(size()),
        ...props.style,
        ...controlTransitionStyle(
          reduced(),
          "background-color, border-color, transform, opacity",
          "fast",
        ),
      }}
      activeStyle={controlActiveScaleStyle(reduced())}
    >
      {() => (props.loading ? <Icon name="loader" size={resolveIconSize(size())} tone={resolveButtonIconTone(variant(), Boolean(props.selected))} /> : null)}
      {() => {
        const child =
          typeof props.children === "function"
            ? (props.children as () => JSX.Element)()
            : props.children;
        return typeof child === "string" || typeof child === "number" ? (
          <Text class={resolveTextClass(variant(), Boolean(props.selected), size())}>
            {String(child)}
          </Text>
        ) : (
          child
        );
      }}
      {() => (props.trailing ? props.trailing : null)}
    </BaseButton>
  );
}
