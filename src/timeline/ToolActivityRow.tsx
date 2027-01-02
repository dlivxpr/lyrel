import { Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TimelineItemDto } from "lyrel-native";
import { autoExpandReasoning, contentFontSize } from "../store";
import {
  Button,
  DiffView,
  Icon,
  IconButton,
  TextView,
  ToolShimmer,
  type TextViewDocument,
  type TextViewInline,
} from "../ui";
import type { TimelineDisplayEntry } from "./activity_aggregator";
import { summarizeToolCall } from "./tool_call_normalizer";

export function plainTextToDocument(raw: string): TextViewDocument {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { blocks: [] };
  }
  const lines = trimmed.split(/\r?\n/);
  const content: TextViewInline[] = [];
  for (let i = 0; i < lines.length; i++) {
    if (i > 0) {
      content.push({ type: "break" });
    }
    if (lines[i].length > 0) {
      content.push({ type: "text", text: lines[i] });
    }
  }
  return {
    blocks: [{ type: "paragraph", content }],
  };
}

function toolKindDisplayLabel(kind: string): string {
  if (kind === "read") return t("timelineActions.toolKindRead");
  if (kind === "search") return t("timelineActions.toolKindSearch");
  if (kind === "edit") return t("timelineActions.toolKindEdit");
  if (kind === "shell") return t("timelineActions.toolKindShell");
  if (kind === "fetch") return t("timelineActions.toolKindFetch");
  if (kind === "subagent") return t("timelineActions.toolKindSubagent");
  return kind || t("timelineActions.toolKindGeneric");
}

function resolveToolIcon(iconKind: string, open: boolean, failed: boolean) {
  if (open) return "chevron-down" as const;
  if (failed) return "triangle-alert" as const;
  switch (iconKind) {
    case "shell":
    case "worktree_setup":
      return "terminal" as const;
    case "read":
      return "eye" as const;
    case "edit":
    case "write":
      return "pencil" as const;
    case "search":
      return "search" as const;
    case "fetch":
      return "globe" as const;
    case "sub_agent":
    case "subagent":
    case "task":
      return "bot" as const;
    case "thinking":
    case "plan":
      return "brain" as const;
    case "speak":
      return "mic" as const;
    default:
      return "wrench" as const;
  }
}

export interface ToolActivityRowCallbacks {
  isExpanded: (id: string) => boolean;
  isGroupExpanded: (groupId: string) => boolean;
  hasGroupExpandedKey: (groupId: string) => boolean;
  isHovered: (id: string) => boolean;
  setHovered: (id: string, hovered: boolean) => void;
  toggleExpanded: (id: string) => void;
  toggleGroup: (groupId: string) => void;
  onLinkPress: (rawUrl: string) => void;
  reducedMotion?: boolean;
}

/**
 * Stateless recycled-List renderer for a single `tool_call` (including `PlanCard`
 * and `SpeakMessage` specializations). All interactive state lives on the timeline host.
 */
export function renderToolCallCard(
  entry: TimelineItemDto,
  ctx: ToolActivityRowCallbacks,
): JSX.Element {
  const payload = (entry.item && typeof entry.item === "object"
    ? entry.item
    : {}) as Record<string, unknown>;
  const summary = summarizeToolCall(payload);
  const open = ctx.isExpanded(entry.id);
  const running = summary.status === "running";
  const failed = summary.status === "failed";
  const toolIconName = resolveToolIcon(summary.iconKind, open, failed);

  // Standalone collapsible PlanCard
  if (summary.detailType === "plan") {
    return (
      <View
        testID={`timeline-plan-card-${entry.id}`}
        class="overflow-hidden rounded-lg border border-border bg-surface-1"
      >
        <Button
          testID={`timeline-tool-toggle-${entry.id}`}
          variant="ghost"
          size="sm"
          class="h-9 w-full justify-between rounded-none px-3 hover:bg-surface-hover"
          onPress={() => ctx.toggleExpanded(entry.id)}
        >
          <View class="flex-row items-center gap-2">
            <Icon
              name={open ? "chevron-down" : "chevron-right"}
              size="xs"
              tone="muted-foreground"
            />
            <Icon name="list-todo" size="sm" tone="foreground" />
            <Text class="text-sm font-medium text-foreground">{summary.title}</Text>
          </View>
        </Button>
        {open && summary.content ? (
          <View class="border-t border-border px-3 py-2.5">
            <TextView markdown={summary.content} selectable />
          </View>
        ) : null}
      </View>
    );
  }

  // Standalone SpeakMessage row
  if (summary.detailType === "speak") {
    return (
      <View testID={`timeline-speak-row-${entry.id}`} class="gap-2 py-3">
        <View class="flex-row items-center gap-2">
          <Icon name="mic-vocal" size="xs" tone="muted-foreground" />
          <Text class="text-sm text-muted-foreground">{t("message.speak.header")}</Text>
        </View>
        <Text class="leading-relaxed text-foreground" style={{ fontSize: contentFontSize() }}>
          {summary.content ?? summary.secondaryLabel ?? summary.detailText}
        </Text>
      </View>
    );
  }

  const hovered = ctx.isHovered(entry.id);
  const isActive = open || hovered;
  const hasBody = Boolean(summary.unifiedDiff || summary.detailText || summary.errorText);
  const displayIconName = open
    ? ("chevron-down" as const)
    : hovered
      ? ("chevron-right" as const)
      : toolIconName;

  return (
    <View
      testID={`timeline-tool-row-${entry.id}`}
      class={
        open && hasBody
          ? "my-0.5 w-full overflow-hidden rounded-lg border border-border"
          : "my-0.5 w-full"
      }
      onMouseEnter={() => ctx.setHovered(entry.id, true)}
      onMouseLeave={() => ctx.setHovered(entry.id, false)}
    >
      <View
        class={`flex-row items-center gap-1 ${
          open && hasBody
            ? "h-7 w-full bg-surface-hover px-2"
            : open
              ? "h-7 self-start rounded-full bg-surface-hover px-2"
              : "h-7 w-full rounded-lg px-2 hover:bg-surface-hover"
        }`}
      >
        <Button
          testID={`timeline-tool-toggle-${entry.id}`}
          variant="ghost"
          size="sm"
          class="h-7 min-w-0 flex-1 justify-start rounded-none border-0 bg-transparent px-0 py-0 hover:bg-transparent"
          onPress={() => ctx.toggleExpanded(entry.id)}
        >
          <View class="min-w-0 flex-1 flex-row items-center gap-2">
            <View class="size-[22px] shrink-0 items-center justify-center">
              <Icon
                name={displayIconName}
                size="xs"
                tone={failed ? "status-danger" : isActive ? "foreground" : "muted-foreground"}
              />
            </View>
            <Text
              class={`shrink-0 text-sm ${
                failed
                  ? "text-status-danger"
                  : isActive
                    ? "text-foreground"
                    : "text-muted-foreground"
              }`}
            >
              {summary.title}
            </Text>
            {summary.secondaryLabel ? (
              <Text
                class={`min-w-0 flex-1 truncate text-xs ${
                  isActive ? "text-foreground" : "text-foreground-extra-muted"
                }`}
              >
                {summary.secondaryLabel}
              </Text>
            ) : null}
            {running ? (
              <ToolShimmer
                testID={`timeline-tool-shimmer-${entry.id}`}
                reducedMotion={ctx.reducedMotion}
                widthClass="w-10"
              />
            ) : null}
          </View>
        </Button>
        {summary.filePath ? (
          <IconButton
            testID={`timeline-tool-open-file-${entry.id}`}
            icon="file-symlink"
            size="sm"
            variant="ghost"
            class="size-6 shrink-0 rounded-md"
            accessibilityLabel={`Open ${summary.filePath}`}
            onPress={() => ctx.onLinkPress(summary.filePath!)}
          />
        ) : null}
      </View>
      {open && hasBody ? (
        <View class="border-t border-border bg-surface-1 px-3 py-2">
          {summary.unifiedDiff ? (
            <DiffView
              patch={summary.unifiedDiff}
              layout="unified"
              indicators="bars"
              reducedMotion={ctx.reducedMotion}
              class="w-full"
            />
          ) : summary.detailText ? (
            <Text class="font-mono text-xs text-foreground">{summary.detailText}</Text>
          ) : null}
          {summary.errorText ? (
            <View class="mt-2 gap-1 rounded-md border border-status-danger/40 bg-status-danger-tint px-2.5 py-2">
              <Text class="text-[11px] font-medium text-status-danger">ERROR</Text>
              <Text class="font-mono text-xs text-status-danger">{summary.errorText}</Text>
            </View>
          ) : null}
        </View>
      ) : null}
    </View>
  );
}

/**
 * Stateless recycled-List renderer for a collapsed `turn_summary` entry.
 */
export function renderTurnSummaryRow(
  getSummary: () => Extract<TimelineDisplayEntry, { kind: "turn_summary" }> | null,
  ctx: ToolActivityRowCallbacks,
): JSX.Element {
  const isThoughtOnly = () => {
    const s = getSummary();
    return Boolean(s && s.items.length > 0 && s.items.every((w) => w.itemType === "reasoning"));
  };
  const isOpen = () => {
    const s = getSummary();
    if (!s) return false;
    return ctx.hasGroupExpandedKey(s.id)
      ? ctx.isGroupExpanded(s.id)
      : isThoughtOnly()
        ? autoExpandReasoning()
        : false;
  };
  const isHovered = () => {
    const s = getSummary();
    return Boolean(s && ctx.isHovered(s.id));
  };
  const isActive = () => isOpen() || isHovered();
  const hasFailed = () => (getSummary()?.failedCount ?? 0) > 0;
  const hasRunning = () => (getSummary()?.runningCount ?? 0) > 0;
  const label = () => {
    const s = getSummary();
    if (!s) return "";
    return isThoughtOnly() ? t("timeline.thoughtSummary") : s.summaryLabel;
  };
  const summaryId = getSummary()?.id ?? "";

  return (
    <View
      testID={`timeline-turn-summary-${summaryId}`}
      class="w-full gap-1.5 py-0.5"
      onMouseEnter={() => {
        const s = getSummary();
        if (s) ctx.setHovered(s.id, true);
      }}
      onMouseLeave={() => {
        const s = getSummary();
        if (s) ctx.setHovered(s.id, false);
      }}
    >
      <Button
        testID={`timeline-turn-summary-toggle-${summaryId}`}
        variant="ghost"
        size="sm"
        class={
          isThoughtOnly()
            ? isOpen()
              ? "h-8 w-full justify-start rounded-t-lg rounded-b-none border border-border bg-surface-hover px-2.5 py-0 hover:bg-surface-hover"
              : "h-8 self-start rounded-lg border border-transparent px-2 py-0 hover:bg-surface-hover"
            : isOpen()
              ? "h-8 self-start rounded-full border border-transparent bg-surface-hover px-2.5 py-0 hover:bg-surface-hover"
              : "h-8 self-start rounded-full border border-transparent px-2 py-0 hover:bg-surface-hover"
        }
        onPress={() => {
          const s = getSummary();
          if (s) ctx.toggleGroup(s.id);
        }}
      >
        <View class="flex-row items-center gap-2">
          <Icon
            name={
              isOpen()
                ? "chevron-down"
                : isHovered()
                  ? "chevron-right"
                  : hasFailed()
                    ? "triangle-alert"
                    : isThoughtOnly()
                      ? "brain"
                      : "summary"
            }
            size="xs"
            tone={hasFailed() ? "status-danger" : isActive() ? "foreground" : "muted-foreground"}
          />
          <Text class={`text-sm ${isActive() ? "text-foreground" : "text-muted-foreground"}`}>
            {label()}
          </Text>
          {() =>
            hasRunning() ? (
              <ToolShimmer reducedMotion={ctx.reducedMotion} widthClass="w-10" />
            ) : null
          }
        </View>
      </Button>
      {() => {
        if (!isOpen()) return null;
        const s = getSummary();
        if (!s) return null;
        if (isThoughtOnly()) {
          return (
            <View
              testID={`timeline-thought-box-${s.id}`}
              class="w-full overflow-hidden rounded-b-lg rounded-t-none border border-t-0 border-border bg-surface-1 px-3.5 py-3"
            >
              <TextView
                document={plainTextToDocument(
                  s.items
                    .map((w) => {
                      const rp = (w.item && typeof w.item === "object"
                        ? w.item
                        : {}) as Record<string, unknown>;
                      return typeof rp.text === "string" ? rp.text.trim() : "";
                    })
                    .filter(Boolean)
                    .join("\n\n"),
                )}
                classes={{
                  root: "text-[13px] text-muted-foreground",
                  paragraph: "text-[13px] text-muted-foreground",
                }}
                selectable
              />
            </View>
          );
        }
        return (
          <View class="ml-px w-full gap-1.5 border-l border-border pl-[19px]">
            {s.items.map((w) => {
              if (w.itemType === "reasoning") {
                const rp = (w.item && typeof w.item === "object"
                  ? w.item
                  : {}) as Record<string, unknown>;
                const rtext = typeof rp.text === "string" ? rp.text : "";
                return (
                  <View class="w-full overflow-hidden rounded-lg border border-border bg-surface-1 px-3 py-2">
                    <TextView
                      document={plainTextToDocument(rtext)}
                      classes={{
                        root: "text-[13px] text-muted-foreground",
                        paragraph: "text-[13px] text-muted-foreground",
                      }}
                      selectable
                    />
                  </View>
                );
              }
              return renderToolCallCard(w, ctx);
            })}
          </View>
        );
      }}
    </View>
  );
}

/**
 * Stateless recycled-List renderer for a consecutive `tool_group` entry.
 */
export function renderToolGroupRow(
  display: Extract<TimelineDisplayEntry, { kind: "tool_group" }>,
  ctx: ToolActivityRowCallbacks,
): JSX.Element {
  const open = ctx.isGroupExpanded(display.id);
  const hovered = ctx.isHovered(display.id);
  const isActive = open || hovered;
  const hasRunning = display.runningCount > 0;
  const hasFailed = display.failedCount > 0;

  return (
    <View
      testID={`timeline-tool-group-${display.id}`}
      class="gap-1 py-0.5"
      onMouseEnter={() => ctx.setHovered(display.id, true)}
      onMouseLeave={() => ctx.setHovered(display.id, false)}
    >
      <Button
        testID={`timeline-tool-group-toggle-${display.id}`}
        variant="ghost"
        size="sm"
        class={`h-7 self-start rounded-full px-2 py-0 ${
          open ? "bg-surface-hover" : "hover:bg-surface-hover"
        }`}
        onPress={() => ctx.toggleGroup(display.id)}
      >
        <View class="flex-row items-center gap-2">
          <Icon
            name={
              open
                ? "chevron-down"
                : hovered
                  ? "chevron-right"
                  : hasFailed
                    ? "triangle-alert"
                    : "wrench"
            }
            size="xs"
            tone={hasFailed ? "status-danger" : isActive ? "foreground" : "muted-foreground"}
          />
          <Text class={`text-sm ${isActive ? "text-foreground" : "text-muted-foreground"}`}>
            {display.summaryLabel ??
              t("timelineActions.toolGroupTitle", {
                count: display.items.length,
                kind: toolKindDisplayLabel(display.toolKind),
              })}
          </Text>
          {hasRunning ? (
            <ToolShimmer reducedMotion={ctx.reducedMotion} widthClass="w-10" />
          ) : null}
        </View>
      </Button>

      {open ? (
        <View class="ml-px gap-0.5 border-l border-border pl-[19px]">
          {display.items.map((toolItem) =>
            toolItem.itemType === "reasoning" ? (
              <View class="py-1">
                <Text class="text-xs text-muted-foreground">
                  {typeof (toolItem.item as Record<string, unknown> | undefined)?.text === "string"
                    ? String((toolItem.item as Record<string, unknown>).text)
                    : ""}
                </Text>
              </View>
            ) : (
              renderToolCallCard(toolItem, ctx)
            ),
          )}
        </View>
      ) : null}
    </View>
  );
}
