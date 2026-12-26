import { signal, Text, View, type JSX } from "nsh";
import { Button as BaseButton, Collapsible as BaseCollapsible } from "nsh/base";
import { currentDensity } from "../density";
import { Icon } from "../icons";
import { motionSpring } from "../motion";
import { controlTextSizeClass } from "../controls/styles";
import { controlTransitionStyle, effectiveReducedMotion } from "./styles";

/** Props for the styled [`Collapsible`] wrapping `nsh/base` `Collapsible`. */
export interface CollapsibleProps {
  /** Controlled expanded state. */
  open?: boolean;
  /** Initial uncontrolled expanded state (used when `open` is omitted). */
  defaultOpen?: boolean;
  /** Enables native spring height reveal (automatically disabled under reduced motion). Defaults to `true`. */
  reveal?: boolean;
  /** Optional spring physics override for the reveal animation. */
  revealSpring?: { stiffness?: number; damping?: number; mass?: number; velocity?: number; frameRate?: number } | null;
  /** Optional trigger label rendered with accessible `role="button"`, `expanded` state, and rotating chevron. */
  triggerLabel?: string;
  /** Optional accessible name for the default trigger button. */
  triggerAccessibilityLabel?: string;
  /** Optional test identifier for the default trigger button. */
  triggerTestID?: string;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier for the root collapsible. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Always-visible header/trigger area (`nsh/base` `children`). Overrides `triggerLabel` when provided. */
  children?: JSX.Element;
  /** Expandable region (`nsh/base` `content`). */
  content?: JSX.Element;
  /** Fired when the default trigger toggles expansion. */
  onOpenChange?: (event: { open: boolean }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Collapsible`.
 * Remember NSH `0.11.0` uses `children` for the always-visible trigger/header
 * and `content` for the expanded region.
 * Wires native `reveal={!reduced}` + `revealSpring` and accessible trigger semantics.
 */
export function Collapsible(props: CollapsibleProps): JSX.Element {
  const internalOpen = signal(Boolean(props.defaultOpen));
  const isOpen = () => (props.open !== undefined ? props.open : internalOpen());
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const reveal = () => !reduced() && (props.reveal ?? true);
  const revealSpring = () => (reduced() ? null : (props.revealSpring ?? motionSpring.snappy));
  const minHeight = () => currentDensity().rows.default;

  const toggle = () => {
    const next = !isOpen();
    if (props.open === undefined) {
      internalOpen.set(next);
    }
    props.onOpenChange?.({ open: next });
  };

  const defaultTrigger = () => (
    <BaseButton
      testID={props.triggerTestID}
      role="button"
      expanded={isOpen()}
      accessibilityLabel={props.triggerAccessibilityLabel}
      accessibilityState={{ expanded: isOpen() }}
      onPress={toggle}
      class="flex-row items-center justify-between gap-2 rounded-(--radius) px-3 py-2 hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring"
      style={{
        minHeight: minHeight(),
        ...controlTransitionStyle(reduced(), "background-color", "fast"),
      }}
    >
      <Text class={`${controlTextSizeClass("md")} font-medium text-foreground`}>
        {props.triggerLabel ?? ""}
      </Text>
      <View
        style={{
          transform: [{ rotate: isOpen() ? "90deg" : "0deg" }],
          ...controlTransitionStyle(reduced(), "transform", "normal"),
        }}
      >
        <Icon name="chevron-right" size="sm" tone="muted-foreground" />
      </View>
    </BaseButton>
  );

  return (
    <BaseCollapsible
      testID={props.testID}
      open={isOpen()}
      reveal={reveal()}
      revealSpring={revealSpring()}
      class={`rounded-(--radius) border border-border bg-card ${props.class ?? ""}`}
      content={props.content ? <View class="border-t border-border px-3 py-2.5">{props.content}</View> : undefined}
    >
      {props.children ?? defaultTrigger()}
    </BaseCollapsible>
  );
}
