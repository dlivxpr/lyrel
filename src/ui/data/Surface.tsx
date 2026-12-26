import { View, type JSX } from "nsh";

/** Semantic elevation/background variants for [`Surface`]. */
export type SurfaceVariant = "default" | "card" | "muted" | "popover" | "sidebar";

/** Theme-aligned radius token steps for [`Surface`]. */
export type SurfaceRadius = "none" | "sm" | "md" | "lg";

/** Props for the semantic [`Surface`] container primitive. */
export interface SurfaceProps {
  /** Surface background and text role. Defaults to `"card"`. */
  variant?: SurfaceVariant;
  /** Draws a 1px semantic border (`border-border` / `border-sidebar-border`). */
  bordered?: boolean;
  /** Applies standard container padding (`p-3`). */
  padded?: boolean;
  /** Theme radius step. Defaults to `"md"` (`rounded-(--radius)`). */
  radius?: SurfaceRadius;
  /** Accessible role when the surface forms a semantic region. */
  role?: "region" | "group" | "none";
  /** Accessible label for landmark surfaces. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Surface child content. */
  children?: JSX.Element;
}

const VARIANT_CLASSES: Record<SurfaceVariant, string> = {
  default: "bg-background text-foreground",
  card: "bg-card text-card-foreground",
  muted: "bg-muted text-muted-foreground",
  popover: "bg-popover text-popover-foreground shadow-md",
  sidebar: "bg-sidebar text-sidebar-foreground",
};

const RADIUS_CLASSES: Record<SurfaceRadius, string> = {
  none: "rounded-none",
  sm: "rounded-sm",
  md: "rounded-(--radius)",
  lg: "rounded-lg",
};

/**
 * Semantic container/elevation primitive drawing strictly from theme surface,
 * border, and radius tokens.
 */
export function Surface(props: SurfaceProps): JSX.Element {
  const variant = () => props.variant ?? "card";
  const borderClass = () => {
    if (!props.bordered) return "";
    return variant() === "sidebar" ? "border border-sidebar-border" : "border border-border";
  };
  const paddingClass = () => (props.padded ? "p-3" : "");
  const radiusClass = () => RADIUS_CLASSES[props.radius ?? "md"];

  return (
    <View
      testID={props.testID}
      role={props.role}
      accessibilityLabel={props.accessibilityLabel}
      class={`${VARIANT_CLASSES[variant()]} ${borderClass()} ${paddingClass()} ${radiusClass()} ${props.class ?? ""}`}
    >
      {props.children}
    </View>
  );
}
