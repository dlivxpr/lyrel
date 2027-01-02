import { cleanup, Clipboard, effect, platform, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { commandBus } from "../actions";
import {
  Button,
  formatElapsedDuration,
  HoverCard,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  Sheet,
} from "../ui";
import { AgentSessionUsageCard } from "../usage";
import type { TurnSummary } from "./activity_aggregator";

function formatTurnEndTime(raw: string | null): string | null {
  if (!raw) return null;
  const date = new Date(raw);
  if (!Number.isFinite(date.getTime())) return null;
  const hours = String(date.getHours()).padStart(2, "0");
  const minutes = String(date.getMinutes()).padStart(2, "0");
  return `${hours}:${minutes}`;
}

export interface TurnFooterBarProps {
  summary: TurnSummary;
  inputTokens?: number | null;
  outputTokens?: number | null;
  contextWindowTokens?: number | null;
  /** Externalized copy feedback keyed by turn ID (`"idle" | "copied" | "failed"`). */
  copyState?: "idle" | "copied" | "failed";
  /** Externalized mobile Sheet open state keyed by turn ID. */
  usageSheetOpen?: boolean;
  /** Externalized hover/tap reveal state for duration ↔ end timestamp swap. */
  timingRevealed?: boolean;
  /** Optional provider/source hint to display linked **Usage report** card. */
  providerId?: string | null;
  /** True inside read-only provider subagent panes (disables Fork & Rewind). */
  readOnly?: boolean;
  reducedMotion?: boolean;
  onCopyStateChange?: (turnId: string, state: "idle" | "copied" | "failed") => void;
  onUsageSheetOpenChange?: (turnId: string, open: boolean) => void;
  onTimingRevealChange?: (turnId: string, revealed: boolean) => void;
  onRequestRewind?: (summary: TurnSummary) => void;
  onFork?: (summary: TurnSummary, target: "tab" | "workspace") => void;
}

/**
 * Compact footer rendered below each turn with Copy, duration, context window,
 * single-Agent Usage report (Desktop `HoverCard` / Mobile `Sheet`), Rewind, and Fork menu.
 * Contains ZERO persistent `signal()` allocations so it is 100% safe inside recycled `List` rows.
 */
export function TurnFooterBar(props: TurnFooterBarProps): JSX.Element {
  let popUsageOverlay: (() => void) | null = null;
  const detachUsageOverlay = () => {
    popUsageOverlay?.();
    popUsageOverlay = null;
  };
  if (!platform.desktop) {
    effect(() => {
      const isOpen = Boolean(props.usageSheetOpen);
      queueMicrotask(() => {
        if (isOpen && props.usageSheetOpen) {
          if (!popUsageOverlay) {
            popUsageOverlay = commandBus.pushOverlay({
              id: `turn-usage-sheet-${props.summary.turnId}`,
              dismiss: () => props.onUsageSheetOpenChange?.(props.summary.turnId, false),
            });
          }
        } else {
          detachUsageOverlay();
        }
      });
    });
    cleanup(() => detachUsageOverlay());
  }

  const durationLabel = () => {
    const ms = props.summary.durationMs;
    if (ms === null) return null;
    return formatElapsedDuration(ms);
  };
  const endedAtLabel = () =>
    props.summary.completed ? formatTurnEndTime(props.summary.endedAt) : null;
  const hasProviderMetrics = () =>
    (props.inputTokens != null && props.inputTokens > 0) ||
    (props.outputTokens != null && props.outputTokens > 0) ||
    props.contextWindowTokens != null;
  const contextTokens = () => {
    if (props.contextWindowTokens != null) return props.contextWindowTokens;
    if (props.inputTokens != null && props.outputTokens != null) {
      return props.inputTokens + props.outputTokens;
    }
    return null;
  };

  let copyResetTimer: ReturnType<typeof setTimeout> | null = null;
  cleanup(() => {
    if (copyResetTimer !== null) {
      clearTimeout(copyResetTimer);
      copyResetTimer = null;
    }
  });

  const handleCopy = (): void => {
    const text = props.summary.copyText;
    if (!text) return;
    const turnId = props.summary.turnId;
    void Clipboard.writeText(text)
      .then(() => {
        props.onCopyStateChange?.(turnId, "copied");
        if (copyResetTimer !== null) clearTimeout(copyResetTimer);
        copyResetTimer = setTimeout(() => {
          copyResetTimer = null;
          props.onCopyStateChange?.(turnId, "idle");
        }, 2000);
      })
      .catch(() => {
        props.onCopyStateChange?.(turnId, "failed");
      });
  };

  const renderUsageBody = (): JSX.Element => (
    <View testID={`turn-usage-report-${props.summary.turnId}`} class="min-w-48 gap-1.5">
      <Text role="header" class="text-xs font-semibold text-foreground">
        {t("timelineActions.turnUsageTitle")}
      </Text>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineActions.turnUsageInput")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(props.inputTokens ?? 0)}
        </Text>
      </View>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineActions.turnUsageOutput")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(props.outputTokens ?? 0)}
        </Text>
      </View>
      <View class="flex-row items-center justify-between gap-4">
        <Text class="text-xs text-muted-foreground">{t("timelineActions.turnUsageContext")}</Text>
        <Text class="text-xs font-medium text-foreground tabular-nums">
          {String(contextTokens() ?? 0)}
        </Text>
      </View>
      {durationLabel() ? (
        <View class="flex-row items-center justify-between gap-4">
          <Text class="text-xs text-muted-foreground">{t("timelineActions.turnUsageDuration")}</Text>
          <Text class="text-xs font-medium text-foreground tabular-nums">{durationLabel()}</Text>
        </View>
      ) : null}
      <AgentSessionUsageCard providerId={props.providerId} />
    </View>
  );

  return (
    <View
      testID={`turn-footer-${props.summary.turnId}`}
      class="mt-5 flex-row items-center gap-2 pb-8"
      style={{ minHeight: 24 }}
    >
      {props.summary.completed && props.summary.copyText ? (
        <IconButton
          testID={`turn-copy-btn-${props.summary.turnId}`}
          icon={props.copyState === "copied" ? "check" : "copy"}
          size="sm"
          variant="ghost"
          accessibilityLabel={
            props.copyState === "copied"
              ? t("timelineActions.turnCopied")
              : props.copyState === "failed"
                ? t("timelineActions.turnCopyFailed")
                : t("timelineActions.turnCopy")
          }
          onPress={handleCopy}
        />
      ) : null}

      {props.readOnly ? null : (
        <Menu
          testID={`turn-fork-menu-${props.summary.turnId}`}
          presentation="auto"
          reducedMotion={props.reducedMotion}
          trigger={
            <Button
              testID={`turn-fork-btn-${props.summary.turnId}`}
              variant="ghost"
              size="sm"
              hasPopup
              class="size-7 px-0"
              accessibilityLabel={t("timelineActions.forkAction")}
            >
              <Icon name="split" size="sm" tone="muted-foreground" />
            </Button>
          }
        >
          <MenuItem
            testID={`turn-fork-tab-${props.summary.turnId}`}
            icon="git-branch"
            onSelect={() => props.onFork?.(props.summary, "tab")}
          >
            {t("timelineActions.forkNewTab")}
          </MenuItem>
          <MenuItem
            testID={`turn-fork-workspace-${props.summary.turnId}`}
            icon="folder"
            onSelect={() => props.onFork?.(props.summary, "workspace")}
          >
            {t("timelineActions.forkNewWorkspace")}
          </MenuItem>
        </Menu>
      )}

      {() => {
        if (!hasProviderMetrics()) return null;
        return platform.desktop ? (
          <HoverCard
            openDelay={120}
            closeDelay={180}
            reducedMotion={props.reducedMotion}
            testID={`turn-usage-hovercard-${props.summary.turnId}`}
            trigger={
              <IconButton
                testID={`turn-usage-trigger-${props.summary.turnId}`}
                icon="chart-no-axes-column"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("timelineActions.turnUsageTrigger")}
              />
            }
          >
            {renderUsageBody()}
          </HoverCard>
        ) : (
          <View>
            <IconButton
              testID={`turn-usage-trigger-${props.summary.turnId}`}
              icon="chart-no-axes-column"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("timelineActions.turnUsageTrigger")}
              onPress={() => props.onUsageSheetOpenChange?.(props.summary.turnId, true)}
            />
            <Sheet
              open={Boolean(props.usageSheetOpen)}
              side="bottom"
              detents={["medium"]}
              accessibilityLabel={t("timelineActions.turnUsageTitle")}
              testID={`turn-usage-sheet-${props.summary.turnId}`}
              onOpenChange={({ open }) =>
                props.onUsageSheetOpenChange?.(props.summary.turnId, open)
              }
              footer={
                <Button
                  testID={`turn-usage-sheet-close-${props.summary.turnId}`}
                  variant="outline"
                  size="sm"
                  onPress={() => props.onUsageSheetOpenChange?.(props.summary.turnId, false)}
                >
                  {t("timelineActions.turnUsageClose")}
                </Button>
              }
            >
              <View class="p-4">{renderUsageBody()}</View>
            </Sheet>
          </View>
        );
      }}

      {() => {
        if (!props.summary.completed) return null;
        const dur = durationLabel();
        const ended = endedAtLabel();
        if (!dur && !ended) return null;
        const primary = dur ? t("message.turnFooter.workedFor", { duration: dur }) : (ended ?? "");
        const canSwap = Boolean(dur && ended);
        const showEnded = canSwap && Boolean(props.timingRevealed);
        return (
          <View
            testID={`turn-worked-${props.summary.turnId}`}
            class="pl-1"
            onMouseEnter={() => {
              if (canSwap) props.onTimingRevealChange?.(props.summary.turnId, true);
            }}
            onMouseLeave={() => {
              if (canSwap) props.onTimingRevealChange?.(props.summary.turnId, false);
            }}
            onPress={() => {
              if (canSwap && !platform.desktop) {
                props.onTimingRevealChange?.(props.summary.turnId, !props.timingRevealed);
              }
            }}
            accessibilityLabel={
              ended ? `${primary}, ${t("timelineActions.turnEndedAt", { at: ended })}` : primary
            }
          >
            <Text
              testID="turn-footer-timing-label"
              class="text-[13px] text-muted-foreground tabular-nums"
            >
              {showEnded ? ended : primary}
            </Text>
          </View>
        );
      }}
    </View>
  );
}
