import { type ImageAsset, type JSX } from "nsh";
import { Avatar as BaseAvatar, type AvatarStatus } from "nsh/base";

/** Size scale for [`Avatar`]. */
export type AvatarSize = "sm" | "md" | "lg";

/** Props for the styled [`Avatar`] wrapping `nsh/base` `Avatar`. */
export interface AvatarProps {
  /** Image URL, `asset:/` URI, `data:` URI, or static `ImageAsset`. */
  src?: string | ImageAsset | null;
  /** Person or agent name used for fallback initials and screen-reader label. */
  name?: string | null;
  /** Overrides `name` for screen readers; empty string marks the avatar decorative. */
  accessibilityLabel?: string | null;
  /** Milliseconds to delay showing the fallback while the image loads. */
  fallbackDelay?: number;
  /** Size step (`"sm"` = 24pt, `"md"` = 32pt, `"lg"` = 44pt). Defaults to `"md"`. */
  size?: AvatarSize;
  /** Custom fallback node replacing generated initials. */
  fallback?: JSX.Element;
  /** Optional overlay slot (e.g. presence dot). */
  children?: JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Fired when the underlying image loading status changes. */
  onStatusChange?: (event: { status: AvatarStatus }) => void;
}

const SIZE_CLASSES: Record<AvatarSize, { root: string; text: string }> = {
  sm: { root: "size-6", text: "text-xs font-medium" },
  md: { root: "size-8", text: "text-xs font-semibold" },
  lg: { root: "size-11", text: "text-sm font-semibold" },
};

/**
 * Styled 1:1 wrapper around `nsh/base` `Avatar` with semantic fallback initials,
 * image fade-in transition, and size tokens.
 */
export function Avatar(props: AvatarProps): JSX.Element {
  const sizeSpec = () => SIZE_CLASSES[props.size ?? "md"];

  return (
    <BaseAvatar
      testID={props.testID}
      src={props.src}
      name={props.name}
      accessibilityLabel={props.accessibilityLabel}
      fallbackDelay={props.fallbackDelay}
      fallback={props.fallback}
      onStatusChange={props.onStatusChange}
      class={`relative shrink-0 overflow-hidden rounded-full border border-border bg-muted ${sizeSpec().root} ${props.class ?? ""}`}
      imageClass="h-full w-full rounded-full object-cover transition-opacity"
      fallbackClass={`h-full w-full items-center justify-center rounded-full bg-secondary text-secondary-foreground ${sizeSpec().text}`}
    >
      {props.children}
    </BaseAvatar>
  );
}
