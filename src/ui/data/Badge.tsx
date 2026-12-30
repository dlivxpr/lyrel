import { Text, View, type JSX } from "nsh";

/** Semantic visual variants for [`Badge`]. */
export type BadgeVariant =
  | "default"
  | "secondary"
  | "outline"
  | "success"
  | "warning"
  | "info"
  | "destructive";

/** Size scale for [`Badge`]. */
export type BadgeSize = "sm" | "md";

/** Props for the semantic [`Badge`] primitive. */
export interface BadgeProps {
  /** Semantic color variant. Defaults to `"default"`. */
  variant?: BadgeVariant;
  /** Compact size step. Defaults to `"md"`. */
  size?: BadgeSize;
  /** Optional stable test identifier. */
  testID?: string;
  /** Accessible name when the badge conveys standalone context. */
  accessibilityLabel?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Badge label or compact inline content. */
  children?: JSX.Element;
}

const VARIANT_CONTAINER_CLASSES: Record<BadgeVariant, string> = {
  default: "border border-transparent bg-brand-accent",
  secondary: "border border-transparent bg-surface-3",
  outline: "border border-border-accent bg-transparent",
  success: "border border-transparent bg-status-success-tint",
  warning: "border border-transparent bg-status-warning-tint",
  info: "border border-transparent bg-info/15",
  destructive: "border border-transparent bg-status-danger-tint",
};

const VARIANT_TEXT_CLASSES: Record<BadgeVariant, string> = {
  default: "text-brand-accent-foreground",
  secondary: "text-foreground",
  outline: "text-foreground",
  success: "text-success",
  warning: "text-warning",
  info: "text-info",
  destructive: "text-status-danger",
};

/**
 * Compact semantic status/category badge aligned with Paseo's tinted pill badges.
 */
export function Badge(props: BadgeProps): JSX.Element {
  const variant = () => props.variant ?? "default";
  const size = () => props.size ?? "md";
  const sizeClass = () => (size() === "sm" ? "px-1.5 py-0.5" : "px-2 py-0.5");

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      class={`self-start flex-row items-center gap-1 rounded-full ${sizeClass()} ${VARIANT_CONTAINER_CLASSES[variant()]} ${props.class ?? ""}`}
    >
      {() => {
        const child =
          typeof props.children === "function"
            ? (props.children as () => JSX.Element)()
            : props.children;
        return typeof child === "string" || typeof child === "number" ? (
          <Text class={`text-xs font-normal ${VARIANT_TEXT_CLASSES[variant()]}`}>
            {String(child)}
          </Text>
        ) : (
          child
        );
      }}
    </View>
  );
}
