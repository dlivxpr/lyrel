import { View, type JSX } from "nsh";

/** Axis orientation for [`Separator`]. */
export type SeparatorOrientation = "horizontal" | "vertical";

/** Props for the semantic hairline [`Separator`]. */
export interface SeparatorProps {
  /** Divider axis. Defaults to `"horizontal"`. */
  orientation?: SeparatorOrientation;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes (e.g. margin). */
  class?: string;
}

/**
 * Horizontal or vertical hairline divider drawn with the `bg-border` token.
 *
 * Note: NSH `0.11.0`'s `AccessibilityRole` union omits `"separator"`, so this
 * divider exposes `role="none"` and `importantForAccessibility="no"` instead of
 * casting an invalid role string.
 */
export function Separator(props: SeparatorProps): JSX.Element {
  const orientation = () => props.orientation ?? "horizontal";
  const axisClass = () =>
    orientation() === "vertical" ? "h-full w-px self-stretch bg-border" : "h-px w-full bg-border";

  return (
    <View
      testID={props.testID}
      role="none"
      accessible={false}
      importantForAccessibility="no"
      class={`shrink-0 ${axisClass()} ${props.class ?? ""}`}
    />
  );
}
