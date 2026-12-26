import { context, Text, View, type JSX } from "nsh";
import {
  Accordion as BaseAccordion,
  AccordionHeader as BaseAccordionHeader,
  AccordionItem as BaseAccordionItem,
  AccordionPanel as BaseAccordionPanel,
  AccordionTrigger as BaseAccordionTrigger,
} from "nsh/base";
import { currentDensity } from "../density";
import { Icon } from "../icons";
import { motionSpring } from "../motion";
import { controlTextSizeClass } from "../controls/styles";
import { controlTransitionStyle, effectiveReducedMotion } from "./styles";

interface AccordionContextValue {
  reveal: () => boolean;
  reducedMotion: () => boolean;
}

const AccordionMotionContext = context<AccordionContextValue | null>(null);

/** Props for the styled [`Accordion`] wrapping `nsh/base` `Accordion`. */
export interface AccordionProps {
  /** Controlled list of open item values. */
  value?: string[];
  /** Allows multiple items to remain open at once. */
  multiple?: boolean;
  /** Disables every item trigger inside the accordion. */
  disabled?: boolean;
  /** Enables native spring height reveal on panels (disabled under reduced motion). Defaults to `true`. */
  reveal?: boolean;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`AccordionItem`] elements. */
  children?: JSX.Element;
  /** Fired with the next array of open item values when a trigger is pressed. */
  onChange?: (event: { value: string[] }) => void;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `Accordion` propagating `reveal` and
 * `reducedMotion` preferences to nested triggers and panels.
 */
export function Accordion(props: AccordionProps): JSX.Element {
  const reduced = () => effectiveReducedMotion(props.reducedMotion);
  const ctx: AccordionContextValue = {
    reveal: () => !reduced() && (props.reveal ?? true),
    reducedMotion: reduced,
  };

  return (
    <AccordionMotionContext.Provider value={ctx}>
      <BaseAccordion
        testID={props.testID}
        value={props.value}
        multiple={props.multiple}
        disabled={props.disabled}
        onChange={props.onChange}
        class={`flex-col overflow-hidden rounded-(--radius) border border-border bg-card ${props.class ?? ""}`}
      >
        {props.children}
      </BaseAccordion>
    </AccordionMotionContext.Provider>
  );
}

/** Props for [`AccordionItem`] wrapping `nsh/base` `AccordionItem`. */
export interface AccordionItemProps {
  /** Unique identifier matched against parent `Accordion` `value`. */
  value: string;
  /** Disables this item's trigger. */
  disabled?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`AccordionHeader`] and [`AccordionPanel`]. */
  children?: JSX.Element;
}

/** Styled 1:1 wrapper around `nsh/base` `AccordionItem`. */
export function AccordionItem(props: AccordionItemProps): JSX.Element {
  return (
    <BaseAccordionItem
      testID={props.testID}
      value={props.value}
      disabled={props.disabled}
      class={`border-b border-border last:border-b-0 ${props.class ?? ""}`}
    >
      {props.children}
    </BaseAccordionItem>
  );
}

/** Props for [`AccordionHeader`] wrapping `nsh/base` `AccordionHeader`. */
export interface AccordionHeaderProps {
  /** Heading level reported to screen readers (defaults to `3`). */
  level?: number;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Child [`AccordionTrigger`] and optional header ornaments. */
  children?: JSX.Element;
}

/** Styled 1:1 wrapper around `nsh/base` `AccordionHeader`. */
export function AccordionHeader(props: AccordionHeaderProps): JSX.Element {
  return (
    <BaseAccordionHeader
      testID={props.testID}
      level={props.level ?? 3}
      class={`flex-row items-center ${props.class ?? ""}`}
    >
      {props.children}
    </BaseAccordionHeader>
  );
}

/** Props for [`AccordionTrigger`] wrapping `nsh/base` `AccordionTrigger`. */
export interface AccordionTriggerProps {
  /** Accessible name when children do not provide text. */
  accessibilityLabel?: string | null;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Trigger title or custom element content. */
  children?: JSX.Element;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `AccordionTrigger` with keyboard focus
 * ring, density-aware row height, and rotating Lucide chevron.
 */
export function AccordionTrigger(props: AccordionTriggerProps): JSX.Element {
  const acc = AccordionMotionContext();
  const reduced = () => props.reducedMotion ?? acc?.reducedMotion() ?? effectiveReducedMotion();
  const minHeight = () => currentDensity().rows.default;

  return (
    <BaseAccordionTrigger
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      class={`group flex-1 flex-row items-center justify-between gap-2 px-3 py-2 hover:bg-accent/50 focus-visible:ring-2 focus-visible:ring-ring disabled:opacity-50 ${props.class ?? ""}`}
      style={{
        minHeight: minHeight(),
        ...controlTransitionStyle(reduced(), "background-color", "fast"),
      }}
    >
      {() => (
        <View class="flex-1 flex-row items-center justify-between gap-2">
          {typeof props.children === "string" || typeof props.children === "number" ? (
            <Text class={`${controlTextSizeClass("md")} font-medium text-foreground`}>
              {String(props.children)}
            </Text>
          ) : (
            props.children
          )}
          <View
            class="group-aria-expanded:rotate-180"
            style={controlTransitionStyle(reduced(), "transform", "normal")}
          >
            <Icon name="chevron-down" size="sm" tone="muted-foreground" />
          </View>
        </View>
      )}
    </BaseAccordionTrigger>
  );
}

/** Props for [`AccordionPanel`] wrapping `nsh/base` `AccordionPanel`. */
export interface AccordionPanelProps {
  /** Override native spring height reveal (defaults to parent `Accordion` setting). */
  reveal?: boolean;
  /** Optional spring physics override for reveal motion. */
  revealSpring?: { stiffness?: number; damping?: number; mass?: number; velocity?: number; frameRate?: number } | null;
  /** Keep content mounted while closed. */
  keepMounted?: boolean;
  /** Accessible name for the expanded region. */
  accessibilityLabel?: string | null;
  /** Optional reduced-motion override for previews. */
  reducedMotion?: boolean;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes applied to the inner content wrapper. */
  class?: string;
  /** Panel body content. */
  children?: JSX.Element;
}

/**
 * Styled 1:1 wrapper around `nsh/base` `AccordionPanel`.
 * Padding lives on an inner wrapper view so closed zero-height panels collapse cleanly.
 */
export function AccordionPanel(props: AccordionPanelProps): JSX.Element {
  const acc = AccordionMotionContext();
  const reduced = () => props.reducedMotion ?? acc?.reducedMotion() ?? effectiveReducedMotion();
  const reveal = () => !reduced() && (props.reveal ?? acc?.reveal() ?? true);
  const revealSpring = () => (reduced() ? null : (props.revealSpring ?? motionSpring.snappy));

  return (
    <BaseAccordionPanel
      testID={props.testID}
      reveal={reveal()}
      revealSpring={revealSpring()}
      keepMounted={props.keepMounted}
      accessibilityLabel={props.accessibilityLabel}
    >
      <View class={`px-3 pb-3 pt-0.5 ${props.class ?? ""}`}>{props.children}</View>
    </BaseAccordionPanel>
  );
}
