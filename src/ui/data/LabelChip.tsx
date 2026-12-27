import { Text, View, type JSX } from "nsh";

/** Semantic token mapping for host-defined workspace label color names. */
export type LabelColorToken =
  | "chart-1"
  | "chart-2"
  | "chart-3"
  | "chart-4"
  | "chart-5"
  | "info"
  | "success"
  | "warning"
  | "destructive"
  | "muted-foreground";

const NAMED_COLOR_DOT_CLASS: Record<LabelColorToken, string> = {
  "chart-1": "bg-chart-1",
  "chart-2": "bg-chart-2",
  "chart-3": "bg-chart-3",
  "chart-4": "bg-chart-4",
  "chart-5": "bg-chart-5",
  info: "bg-info",
  success: "bg-success",
  warning: "bg-warning",
  destructive: "bg-destructive",
  "muted-foreground": "bg-muted-foreground",
};

/**
 * Resolves a daemon workspace-label color string (e.g. `"blue"`, `"emerald"`,
 * `"amber"`, `"red"`, `"purple"`) into a semantic theme token so colors stay
 * harmonious in both light and dark modes while distinguishing per-Host replicas.
 */
export function resolveLabelColorToken(color: string | null | undefined): LabelColorToken {
  const key = (color ?? "").trim().toLowerCase();
  switch (key) {
    case "blue":
    case "sky":
    case "indigo":
    case "cyan":
      return "chart-1";
    case "green":
    case "emerald":
    case "teal":
    case "mint":
      return "chart-2";
    case "amber":
    case "yellow":
    case "orange":
    case "gold":
      return "chart-3";
    case "purple":
    case "violet":
    case "pink":
    case "magenta":
      return "chart-4";
    case "red":
    case "rose":
    case "crimson":
    case "coral":
      return "chart-5";
    case "info":
      return "info";
    case "success":
      return "success";
    case "warning":
      return "warning";
    case "destructive":
    case "danger":
      return "destructive";
    default:
      return "muted-foreground";
  }
}

/** Props for the data-colored [`LabelChip`] displaying a per-Host workspace label. */
export interface LabelChipProps {
  /** Label text name. */
  name: string;
  /** Host-scoped color name or CSS color data string. */
  color: string;
  /** Optional owning host identifier used for test/accessibility disambiguation. */
  hostId?: string;
  /** Optional stable test identifier. */
  testID?: string;
  /** Optional layout-only classes. */
  class?: string;
}

/**
 * Renders a compact workspace label chip whose dot preserves the owning Host's
 * independent label color (data color). Named colors map cleanly to semantic
 * theme tokens; explicit CSS hex values from a Host are respected as data.
 */
export function LabelChip(props: LabelChipProps): JSX.Element {
  const isRawCssColor = () => {
    const trimmed = props.color.trim();
    return /^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(trimmed);
  };
  const tokenName = () => resolveLabelColorToken(props.color);

  return (
    <View
      testID={props.testID}
      accessibilityLabel={props.hostId ? `${props.name} (${props.hostId})` : props.name}
      class={`self-start flex-row items-center gap-1 rounded-full border border-border bg-muted px-1.5 py-0.5 ${props.class ?? ""}`}
    >
      {() =>
        isRawCssColor() ? (
          <View
            class="size-1.5 shrink-0 rounded-full"
            style={{ backgroundColor: props.color.trim() }}
          />
        ) : (
          <View class={`size-1.5 shrink-0 rounded-full ${NAMED_COLOR_DOT_CLASS[tokenName()]}`} />
        )
      }
      <Text class="text-xs font-medium text-foreground">{props.name}</Text>
    </View>
  );
}
