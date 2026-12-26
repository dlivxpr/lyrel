import { Text, type JSX } from "nsh";
import {
  Tooltip as BaseTooltip,
  type Align,
  type OpenChangeReason,
  type Placement,
} from "nsh/base";
import { controlTransitionStyle, effectiveReducedMotion } from "./styles";

/** Props for the styled [`Tooltip`] wrapping `nsh/base` `Tooltip`. */
export interface TooltipProps {
  /** Controlled open state. */
  open?: boolean | null;
  /** Initial uncontrolled open state. */
  defaultOpen?: boolean;
  /** Preferred side of the anchor element. Defaults to `"top"`. */
  placement?: Placement;
  /** Alignment along the anchor edge. Defaults to `"center"`. */
  align?: Align;
  /** Gap between anchor and tooltip in points (default `4`). */
  offset?: number;
  /** Safe-area margin in points (default `4`). */
  margin?: number;
  /** Hover delay before showing in ms (default `500`; keyboard focus is immediate). */
  delay?: number;
  /** Disables tooltip display. */
  disabled?: boolean;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes added to the tooltip bubble. */
  class?: string;
  /** Tooltip label or element content (no hover-only critical actions). */
  children?: JSX.Element;
  /** Fired when visibility changes (`"hover"` | `"focus"`). */
  onOpenChange?: (event: { open: boolean; reason: OpenChangeReason }) => void;
  /** Fired when the tooltip becomes visible. */
  onOpen?: () => void;
  /** Fired when the tooltip finishes exiting. */
  onClose?: () => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Tooltip`.
 * Note NSH `0.11.0` uses `startingClass`/`endingClass` (not `popupStartingClass`/`popupEndingClass`).
 * Shown on hover/focus on desktop only unless explicitly controlled via `open`.
 */
export function Tooltip(props: TooltipProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const edgeClass = () => (reduced() ? "opacity-0" : "opacity-0 scale-95");

  return (
    <BaseTooltip
      testID={props.testID}
      open={props.open}
      defaultOpen={props.defaultOpen}
      placement={props.placement}
      align={props.align}
      offset={props.offset}
      margin={props.margin}
      delay={props.delay}
      disabled={props.disabled}
      startingClass={edgeClass()}
      endingClass={edgeClass()}
      class={`rounded-(--radius) border border-border bg-popover px-2.5 py-1.5 shadow-sm ${props.class ?? ""}`}
      style={controlTransitionStyle(
        reduced(),
        reduced() ? "opacity" : "opacity, transform",
        "fast",
      )}
      onOpenChange={props.onOpenChange}
      onOpen={props.onOpen}
      onClose={props.onClose}
    >
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text class="text-xs text-popover-foreground">{String(props.children)}</Text>
        ) : (
          props.children
        )
      }
    </BaseTooltip>
  );
}
