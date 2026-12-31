import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { Button, Icon, ProviderIcon, StatusRing, Surface } from "../ui";

export interface ParentAgentCalloutProps {
  /** Display title of the parent agent (falls back to `"Parent agent"`). */
  parentTitle?: string | null;
  /** Optional provider icon ID for the parent agent. */
  parentProvider?: string | null;
  /** Whether the parent agent is currently running. */
  parentRunning?: boolean;
  /** Navigates back to the parent agent session. */
  onOpenParent?: () => void;
}

/**
 * Paseo-aligned `ParentAgentCallout` (`subagents/parent/callout.tsx`):
 * stands in the Composer's place on a subagent shown without a composer,
 * displaying the parent agent identity and an `"Open parent"` button.
 */
export function ParentAgentCallout(props: ParentAgentCalloutProps): JSX.Element {
  const label = () => props.parentTitle?.trim() || t("subagents.parent.parentAgent");

  return (
    <View class="w-full items-center px-4 pb-4" style={{ minHeight: 75 }}>
      <Surface
        testID="parent-agent-callout"
        variant="card"
        class="w-full max-w-[820px] flex-row items-center gap-3 rounded-2xl border border-border bg-surface-1 p-3 pr-4"
      >
        <View class="relative shrink-0 items-center justify-center">
          {props.parentProvider ? (
            <ProviderIcon provider={props.parentProvider} size="sm" />
          ) : (
            <Icon name="bot" size="sm" tone="foreground" />
          )}
          {props.parentRunning ? (
            <View class="ml-1">
              <StatusRing active size="sm" />
            </View>
          ) : null}
        </View>
        <Text class="min-w-0 flex-1 truncate text-sm font-medium text-foreground">
          {label()}
        </Text>
        <Button
          testID="parent-agent-callout-open"
          variant="secondary"
          size="sm"
          disabled={!props.onOpenParent}
          onPress={() => props.onOpenParent?.()}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon name="corner-up-left" size="sm" tone="foreground" />
            <Text class="text-xs font-medium text-foreground">
              {t("subagents.parent.openParent")}
            </Text>
          </View>
        </Button>
      </Surface>
    </View>
  );
}

export interface ParentAgentPillProps {
  /** Display title of the parent agent (falls back to `"Back to parent"`). */
  parentTitle?: string | null;
  /** Whether the parent agent is currently running. */
  parentRunning?: boolean;
  /** Navigates back to the parent agent session. */
  onOpenParent?: () => void;
}

/**
 * Paseo-aligned `ParentAgentPill` (`subagents/parent/pill.tsx`):
 * compact pill shown in the subagent rail leading back to the parent agent.
 */
export function ParentAgentPill(props: ParentAgentPillProps): JSX.Element {
  const label = () => props.parentTitle?.trim() || t("subagents.parent.backToParent");

  return (
    <Button
      testID="composer-parent-agent-pill"
      variant="ghost"
      size="sm"
      accessibilityLabel={t("subagents.parent.backTo", { label: label() })}
      disabled={!props.onOpenParent}
      onPress={() => props.onOpenParent?.()}
      class="h-7 max-w-[240px] shrink rounded-full border border-border bg-surface-1 pl-2 pr-2.5 hover:bg-surface-hover"
    >
      <View class="min-w-0 flex-row items-center gap-1.5">
        <Icon name="chevron-left" size="xs" tone="muted-foreground" />
        <View
          class={`size-1.5 shrink-0 rounded-full ${
            props.parentRunning ? "bg-status-dot-running" : "bg-foreground-extra-muted"
          }`}
        />
        <Text class="min-w-0 shrink truncate text-xs text-foreground">
          {label()}
        </Text>
      </View>
    </Button>
  );
}
