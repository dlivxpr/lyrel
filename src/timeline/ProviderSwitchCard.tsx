import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Icon, Surface } from "../ui";

export interface ProviderSwitchContextSummaryDto {
  includedItems: number;
  charCount: number;
  budgetChars: number;
  truncated?: boolean;
  omittedReasons?: readonly string[];
}

export interface ProviderSwitchCardProps {
  id: string;
  fromProvider: string;
  toProvider: string;
  fromLabel?: string;
  toLabel?: string;
  fromModel?: string | null;
  toModel?: string | null;
  context?: ProviderSwitchContextSummaryDto | null;
  /** Externalized expansion state keyed by item ID (recycled-List safe). */
  expanded?: boolean;
  onToggleExpand?: (id: string) => void;
}

function formatSwitchEndpoint(providerLabel: string, modelLabel?: string | null): string {
  return modelLabel ? `${providerLabel} (${modelLabel})` : providerLabel;
}

/**
 * Horizontal divider card for in-session provider transitions with optional
 * expandable handoff context summary. Zero persistent row signals.
 */
export function ProviderSwitchCard(props: ProviderSwitchCardProps): JSX.Element {
  const fromDisplay = () => props.fromLabel || props.fromProvider;
  const toDisplay = () => props.toLabel || props.toProvider;
  const title = () =>
    fromDisplay() && toDisplay()
      ? t("message.providerSwitch.switched", {
          from: fromDisplay(),
          to: toDisplay(),
        })
      : t("timeline.providerSwitchTitle");

  const contextLine = () => {
    const ctx = props.context;
    if (!ctx) return null;
    return t("message.providerSwitch.contextSummary", {
      count: ctx.includedItems,
      chars: ctx.charCount.toLocaleString(),
      budget: ctx.budgetChars.toLocaleString(),
    });
  };

  const reasonsLine = () => {
    const ctx = props.context;
    if (!ctx?.truncated || !ctx.omittedReasons?.length) return null;
    const reasons = ctx.omittedReasons
      .map((reason) => {
        if (reason === "tail_window_limit") {
          return t("message.providerSwitch.reasonTailWindow");
        }
        if (reason === "char_budget") {
          return t("message.providerSwitch.reasonCharBudget");
        }
        return reason;
      })
      .join(", ");
    return t("message.providerSwitch.trimmed", { reasons });
  };

  return (
    <View testID="provider-switch-marker" class="gap-2 py-2">
      <View class="w-full flex-row items-center gap-2">
        <View class="h-px min-w-3 flex-1 bg-border" />
        <Button
          testID="provider-switch-marker-toggle"
          variant="ghost"
          size="sm"
          disabled={!props.context || !props.onToggleExpand}
          accessibilityLabel={title()}
          onPress={() => {
            if (props.context) props.onToggleExpand?.(props.id);
          }}
          class="h-7 max-w-[85%] shrink rounded-lg px-2 py-0 hover:bg-surface-hover"
        >
          <View class="min-w-0 flex-row items-center gap-1.5">
            <Icon name="arrow-right-left" size="xs" tone="muted-foreground" />
            <Text class="min-w-0 shrink truncate text-[13px] text-muted-foreground">
              {title()}
            </Text>
            {() =>
              props.context ? (
                <Icon
                  name={props.expanded ? "chevron-down" : "chevron-right"}
                  size="xs"
                  tone="muted-foreground"
                />
              ) : null
            }
          </View>
        </Button>
        <View class="h-px min-w-3 flex-1 bg-border" />
      </View>

      {() => {
        if (!props.expanded || !props.context) return null;
        return (
          <Surface
            testID="provider-switch-marker-details"
            variant="card"
            class="w-full max-w-[480px] gap-1 self-center rounded-md border border-border bg-surface-0 px-3 py-2"
          >
            <Text class="text-xs text-muted-foreground">
              {() =>
                `${formatSwitchEndpoint(fromDisplay(), props.fromModel)} → ${formatSwitchEndpoint(toDisplay(), props.toModel)}`
              }
            </Text>
            {() => {
              const line = contextLine();
              return line ? <Text class="text-xs text-muted-foreground">{line}</Text> : null;
            }}
            {() => {
              const reasons = reasonsLine();
              return reasons ? <Text class="text-xs text-muted-foreground">{reasons}</Text> : null;
            }}
          </Surface>
        );
      }}
    </View>
  );
}
