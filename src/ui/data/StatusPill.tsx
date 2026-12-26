import { Text, View, type JSX } from "nsh";
import { Icon, type IconName, type IconTone } from "../icons";

/** Semantic ADE status tones for [`StatusPill`]. */
export type StatusPillTone = "success" | "warning" | "info" | "destructive" | "muted";

/** Agent Mode safety tier variants mapped to `mode-*` theme tokens. */
export type StatusPillMode = "planning" | "moderate" | "dangerous";

/** Size scale for [`StatusPill`]. */
export type StatusPillSize = "sm" | "md";

/** Props for [`StatusPill`], supporting ADE statuses and Agent Mode safety tiers. */
export interface StatusPillProps {
  /** Semantic status tone. Defaults to `"muted"` when `mode` is not set. */
  tone?: StatusPillTone;
  /** Agent Mode safety tier (`"planning" | "moderate" | "dangerous"`). Overrides `tone` when provided. */
  mode?: StatusPillMode;
  /** Pill size step. Defaults to `"md"`. */
  size?: StatusPillSize;
  /** Renders a small semantic leading dot. */
  dot?: boolean;
  /** Optional leading Lucide icon name. */
  icon?: IconName;
  /** Optional accessible label describing status context. */
  accessibilityLabel?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
  /** Status or mode text content. */
  children?: JSX.Element;
}

interface PillVisualSpec {
  container: string;
  text: string;
  dot: string;
  iconTone: IconTone;
}

const TONE_SPECS: Record<StatusPillTone, PillVisualSpec> = {
  success: {
    container: "border border-success/40 bg-success/15",
    text: "text-success",
    dot: "bg-success",
    iconTone: "success",
  },
  warning: {
    container: "border border-warning/40 bg-warning/15",
    text: "text-warning",
    dot: "bg-warning",
    iconTone: "warning",
  },
  info: {
    container: "border border-info/40 bg-info/15",
    text: "text-info",
    dot: "bg-info",
    iconTone: "info",
  },
  destructive: {
    container: "border border-destructive/40 bg-destructive/15",
    text: "text-destructive",
    dot: "bg-destructive",
    iconTone: "destructive",
  },
  muted: {
    container: "border border-border bg-muted",
    text: "text-muted-foreground",
    dot: "bg-muted-foreground",
    iconTone: "muted-foreground",
  },
};

const MODE_SPECS: Record<StatusPillMode, PillVisualSpec> = {
  planning: {
    container: "border border-mode-planning/50 bg-mode-planning/15",
    text: "text-mode-planning",
    dot: "bg-mode-planning",
    iconTone: "mode-planning",
  },
  moderate: {
    container: "border border-mode-moderate/50 bg-mode-moderate/15",
    text: "text-mode-moderate",
    dot: "bg-mode-moderate",
    iconTone: "mode-moderate",
  },
  dangerous: {
    container: "border border-mode-dangerous/50 bg-mode-dangerous/15",
    text: "text-mode-dangerous",
    dot: "bg-mode-dangerous",
    iconTone: "mode-dangerous",
  },
};

/**
 * Pill indicator for ADE connection/run statuses and Agent Mode safety tiers,
 * using semantic theme tokens (`success`, `warning`, `info`, `destructive`,
 * `mode-planning`, `mode-moderate`, `mode-dangerous`).
 */
export function StatusPill(props: StatusPillProps): JSX.Element {
  const spec = (): PillVisualSpec =>
    props.mode ? MODE_SPECS[props.mode] : TONE_SPECS[props.tone ?? "muted"];
  const sizeClass = () => ((props.size ?? "md") === "sm" ? "px-2 py-0.5 gap-1" : "px-2.5 py-1 gap-1.5");

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.accessibilityLabel}
      role="status"
      class={`self-start flex-row items-center rounded-full ${sizeClass()} ${spec().container} ${props.class ?? ""}`}
    >
      {() =>
        props.icon ? (
          <Icon name={props.icon} size="sm" tone={spec().iconTone} />
        ) : props.dot ? (
          <View class={`size-1.5 shrink-0 rounded-full ${spec().dot}`} />
        ) : null
      }
      {() =>
        typeof props.children === "string" || typeof props.children === "number" ? (
          <Text class={`text-xs font-medium ${spec().text}`}>
            {String(props.children)}
          </Text>
        ) : (
          props.children
        )
      }
    </View>
  );
}
