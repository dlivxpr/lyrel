import {
  cleanup,
  Clipboard,
  computed,
  effect,
  Image,
  List,
  signal,
  Text,
  View,
  type JSX,
  type ListRef,
} from "nsh";
import { t } from "nsh/i18n";
import type { PaneFindMatchDto, TimelineItemDto } from "lyrel-native";
import { commandBus } from "../actions";
import { codeFontFamily, codeFontSize, contentColumnMaxWidth, contentFontSize } from "../store";
import {
  Badge,
  Button,
  Dialog,
  Empty,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  RunningIndicator,
  StatusPill,
  StatusRing,
  StreamingCaret,
  Surface,
  TextView,
  ToolShimmer,
  type TextViewCodeBlock,
  type TextViewCustomNode,
  type TextViewImage,
  type TextViewImageContext,
  type TextViewMath,
  type TextViewRange,
} from "../ui";
import {
  applyPluginTimelineTransformers,
  hasAnyPluginCodeBlockRenderer,
  PluginCodeBlock,
  TimelinePluginCard,
} from "../plugins";
import { TurnFooterBar } from "./TimelineCards";
import {
  buildTimelineDisplayEntries,
  formatWorkspaceLinkTarget,
  getBottomAnchorState,
  isSafeInlineImageUrl,
  parseWorkspaceLink,
  preserveScrollAnchor,
  summarizeToolCall,
  type BottomAnchorState,
  type ParsedTimelineLink,
  type TimelineDisplayEntry,
  type TurnSummary,
} from "./timeline_utils";

function toolKindDisplayLabel(kind: string): string {
  if (kind === "read") return t("timelineDeep.toolKindRead");
  if (kind === "search") return t("timelineDeep.toolKindSearch");
  if (kind === "edit") return t("timelineDeep.toolKindEdit");
  if (kind === "shell") return t("timelineDeep.toolKindShell");
  if (kind === "fetch") return t("timelineDeep.toolKindFetch");
  if (kind === "subagent") return t("timelineDeep.toolKindSubagent");
  return kind || t("timelineDeep.toolKindGeneric");
}

export interface AgentTimelineProps {
  /** Stable ordered timeline items emitted by Rust `TimelineReducer`. */
  items: readonly TimelineItemDto[];
  /** Whether the agent is actively streaming a turn. */
  isRunning: boolean;
  /** Currently active turn ID (when running), used to distinguish completed vs live Fork. */
  activeTurnId?: string | null;
  /** Whether older `wholeTurns` pages exist on the daemon. */
  hasOlder: boolean;
  /** Whether a `wholeTurns` backward pagination request is in flight. */
  loadingOlder?: boolean;
  /** Whether a forward `seq` gap resync is currently running. */
  gapResyncing?: boolean;
  /** Optional status banner text (e.g. "Restoring timeline subscription..."). */
  statusBanner?: string | null;
  /** Optional token usage summary. */
  inputTokens?: number | null;
  outputTokens?: number | null;
  /** Optional provider/source ID hint for the compact single-agent Usage report card. */
  providerId?: string | null;
  /** Optional reduced-motion override for previews/tests. */
  reducedMotion?: boolean;
  /** Highlighted item ID (externalized state owned outside recycled rows). */
  highlightedId?: string | null;
  /** Whether to collapse consecutive same-kind tool calls into group rows (default `true`). */
  groupToolCalls?: boolean;
  /** Whether to render per-turn footers (Usage report, Copy, Rewind, Fork). Default `true`. */
  showTurnFooters?: boolean;
  /** True inside read-only provider subagent panes (disables Fork & Rewind). */
  readOnly?: boolean;
  /** Active `pane-find` matches from `lyrel-native`. */
  findMatches?: readonly PaneFindMatchDto[];
  /** Active global match index from `pane-find`. */
  activeFindIndex?: number | null;
  /** Optional ref callback exposing imperative `ListRef` for scroll anchor verification. */
  listRef?: (ref: ListRef) => void;
  /** Called whenever derived display entries change (lets parent resolve `scrollToIndex` targets). */
  onDisplayEntriesChange?: (entries: readonly TimelineDisplayEntry[]) => void;
  /** Called when the user scrolls near the top or presses "Load earlier turns". */
  onLoadOlder?: () => void;
  /** Called when user presses Rewind on a completed turn footer. */
  onRequestRewind?: (summary: TurnSummary) => void;
  /** Called when user selects a multi-scope Rewind directly from a user message bubble (`DIV-013`). */
  onRequestUserRewind?: (input: {
    seq: number;
    text: string;
    scope: "conversation" | "files" | "both";
  }) => void;
  /** Called when user presses Retry on an error timeline card. */
  onRetry?: () => void;
  /** Called when user selects a Fork target from a turn footer menu. */
  onFork?: (summary: TurnSummary, target: "tab" | "workspace") => void;
  /** Called when a workspace-relative or `path:line(:col)` link is pressed. */
  onWorkspaceLinkJump?: (link: Extract<ParsedTimelineLink, { kind: "workspace_file" }>) => void;
  /** Called when a safe external link or blocked link is pressed. */
  onLinkEvent?: (link: ParsedTimelineLink) => void;
  /** Extension slot for custom code block rendering (e.g. Mermaid / diff / custom highlighter). */
  renderCodeBlock?: (value: TextViewCodeBlock) => JSX.Element;
  /** Extension slot for custom math rendering (e.g. KaTeX). */
  renderMath?: (value: TextViewMath) => JSX.Element;
  /** Extension slot for custom Markdown nodes (mentions, charts, callouts, plugins). */
  renderCustom?: (value: TextViewCustomNode) => JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Virtualized Agent Timeline backed by NSH `List` + `TextView`.
 *
 * Strictly enforces the 3 `List` recycling red lines:
 * 1. Stable domain `id` key (`keyExtractor={(entry) => entry.id}`).
 * 2. Externalized row UI state (`expandedById`, `expandedGroupsById`, `copyStateByTurnId`,
 *    `usageSheetOpenByTurnId`, `previewImage`) owned outside rows.
 * 3. Zero persistent `signal()` created inside recycled row callbacks.
 */
export function AgentTimeline(props: AgentTimelineProps): JSX.Element {
  // Externalized state maps indexed by stable domain `id` — NEVER inside recycled rows.
  const expandedById = signal<Record<string, boolean>>({});
  const expandedGroupsById = signal<Record<string, boolean>>({});
  const copyStateByTurnId = signal<Record<string, "idle" | "copied" | "failed">>({});
  const usageSheetOpenByTurnId = signal<Record<string, boolean>>({});
  const previewImage = signal<TextViewImage | null>(null);
  const bottomAnchor = signal<BottomAnchorState>("sticky-bottom");
  const lastLinkNotice = signal<string | null>(null);
  let innerListRef: ListRef | null = null;
  let popPreviewOverlay: (() => void) | null = null;

  const detachPreviewOverlay = () => {
    popPreviewOverlay?.();
    popPreviewOverlay = null;
  };

  const openImagePreview = (img: TextViewImage) => {
    previewImage.set(img);
    if (!popPreviewOverlay) {
      popPreviewOverlay = commandBus.pushOverlay({
        id: "timeline-image-preview-dialog",
        dismiss: closeImagePreview,
      });
    }
  };

  const closeImagePreview = () => {
    detachPreviewOverlay();
    previewImage.set(null);
  };

  cleanup(() => detachPreviewOverlay());

  const displayEntries = computed<TimelineDisplayEntry[]>(() => {
    const transformedItems = applyPluginTimelineTransformers(props.items);
    return props.groupToolCalls === false
      ? transformedItems.map((item): TimelineDisplayEntry => ({ kind: "item", id: item.id, item }))
      : buildTimelineDisplayEntries(
          transformedItems,
          props.isRunning,
          props.activeTurnId,
          props.showTurnFooters ?? true,
        );
  });

  effect(() => {
    props.onDisplayEntriesChange?.(displayEntries());
  });

  // Externalized `pane-find` match maps keyed by stable item ID.
  const findState = computed(() => {
    const matches = props.findMatches ?? [];
    const byItem: Record<string, TextViewRange[]> = {};
    let activeItemId: string | null = null;
    let activeLocalIdx: number | null = null;
    const globalActive = props.activeFindIndex ?? null;

    for (let i = 0; i < matches.length; i++) {
      const m = matches[i];
      if (!byItem[m.itemId]) {
        byItem[m.itemId] = [];
      }
      byItem[m.itemId].push({ start: m.start, end: m.end });
      if (globalActive !== null && i === globalActive) {
        activeItemId = m.itemId;
        activeLocalIdx = m.matchIndexInItem;
      }
    }
    return { byItem, activeItemId, activeLocalIdx };
  });

  const isExpanded = (id: string): boolean => Boolean(expandedById()[id]);
  const isGroupExpanded = (groupId: string): boolean => Boolean(expandedGroupsById()[groupId]);

  const toggleExpandedWithAnchor = (id: string): void => {
    void preserveScrollAnchor(innerListRef, () => {
      expandedById.update((prev) => ({
        ...prev,
        [id]: !prev[id],
      }));
    });
  };

  const toggleGroupWithAnchor = (groupId: string): void => {
    void preserveScrollAnchor(innerListRef, () => {
      expandedGroupsById.update((prev) => ({
        ...prev,
        [groupId]: !prev[groupId],
      }));
    });
  };

  const handleLinkPress = (rawUrl: string): void => {
    const parsed = parseWorkspaceLink(rawUrl);
    if (parsed.kind === "workspace_file") {
      const target = formatWorkspaceLinkTarget(parsed);
      lastLinkNotice.set(t("timeline.linkJumped", { target }));
      props.onWorkspaceLinkJump?.(parsed);
    } else if (parsed.kind === "blocked") {
      lastLinkNotice.set(parsed.reason);
    }
    props.onLinkEvent?.(parsed);
  };

  const renderSafeImage = (value: TextViewImage, _ctx: TextViewImageContext): JSX.Element => {
    if (!isSafeInlineImageUrl(value.src)) {
      return (
        <View
          testID="timeline-blocked-image"
          class="inline-flex flex-row items-center gap-1 rounded-sm border border-border bg-muted px-2 py-0.5"
        >
          <Badge variant="outline" size="sm">
            {t("timeline.blockedImage")}
          </Badge>
        </View>
      );
    }

    return (
      <Button
        testID={`timeline-image-preview-trigger-${value.alt ?? "img"}`}
        variant="ghost"
        size="sm"
        accessibilityLabel={
          value.alt
            ? `${t("timeline.imagePreviewTitle")}: ${value.alt}`
            : t("timeline.imagePreviewTitle")
        }
        onPress={() => openImagePreview(value)}
        class="h-12 w-12 shrink-0 overflow-hidden p-0.5"
      >
        <Image
          src={value.src}
          accessibilityLabel={value.alt ?? t("timeline.imagePreviewTitle")}
          class="h-10 w-10 rounded-sm border border-border bg-muted object-contain"
        />
      </Button>
    );
  };

  const bindListRef = (ref: ListRef) => {
    innerListRef = ref;
    props.listRef?.(ref);
  };

  const handleTimelineScroll = (event: {
    offset: { x: number; y: number };
    contentSize: { width: number; height: number };
    size: { width: number; height: number };
  }) => {
    bottomAnchor.set(
      getBottomAnchorState({
        offsetY: event.offset.y,
        contentHeight: event.contentSize.height,
        viewportHeight: event.size.height,
        threshold: 64,
      }),
    );
  };

  const returnToBottom = () => {
    innerListRef?.scrollToEnd({ animated: !props.reducedMotion });
    bottomAnchor.set("sticky-bottom");
  };

  const renderToolCallCard = (entry: TimelineItemDto): JSX.Element => {
    const payload = (entry.item && typeof entry.item === "object"
      ? entry.item
      : {}) as Record<string, unknown>;
    const summary = summarizeToolCall(payload);
    const open = isExpanded(entry.id);
    const running = summary.status === "running";
    const failed = summary.status === "failed";
    const toolIconName = open
      ? "chevron-down"
      : failed
        ? "alert-circle"
        : "terminal";
    return (
      <View testID={`timeline-tool-row-${entry.id}`} class="gap-1 py-0.5">
        <Button
          testID={`timeline-tool-toggle-${entry.id}`}
          variant="ghost"
          size="sm"
          class="h-6 self-start rounded-md px-1.5 py-0 hover:bg-accent/50"
          onPress={() => toggleExpandedWithAnchor(entry.id)}
        >
          <View class="flex-row items-center gap-1.5">
            <Icon
              name={toolIconName}
              size="sm"
              tone={failed ? "destructive" : "muted-foreground"}
            />
            <Text
              class={`text-xs ${
                failed
                  ? "font-medium text-destructive"
                  : "text-muted-foreground"
              }`}
            >
              {summary.title}
            </Text>
            {running ? (
              <ToolShimmer
                testID={`timeline-tool-shimmer-${entry.id}`}
                reducedMotion={props.reducedMotion}
                widthClass="w-12"
              />
            ) : null}
          </View>
        </Button>
        {open && summary.detailText ? (
          <View class="ml-2 rounded-md border-l-2 border-border/70 bg-muted/40 px-3 py-2">
            <Text class="font-mono text-xs text-muted-foreground">
              {summary.detailText}
            </Text>
          </View>
        ) : null}
      </View>
    );
  };

  // Recycled row renderer: ZERO persistent `signal()` allocations allowed here!
  const renderRow = (
    entryAccessor: () => TimelineDisplayEntry,
    _index: () => number,
  ): JSX.Element => {
    const colMax = contentColumnMaxWidth();
    return (
      <View
        testID={`timeline-row-${entryAccessor().id}`}
        class="w-full items-center px-5 py-1.5"
      >
        <View
          class={`w-full ${
            (props.highlightedId && props.highlightedId === entryAccessor().id) ||
            (findState().activeItemId && findState().activeItemId === entryAccessor().id)
              ? "rounded-md bg-accent/50"
              : ""
          }`}
          style={colMax ? { maxWidth: colMax } : undefined}
        >
        {() => {
          const display = entryAccessor();

          if (display.kind === "turn_footer") {
            const turnId = display.summary.turnId;
            const footers = displayEntries().filter((d) => d.kind === "turn_footer");
            const isLatestFooter =
              footers.length === 0 ||
              footers[footers.length - 1]?.id === display.id;
            return (
              <TurnFooterBar
                summary={display.summary}
                inputTokens={isLatestFooter ? props.inputTokens : null}
                outputTokens={isLatestFooter ? props.outputTokens : null}
                providerId={props.providerId}
                copyState={copyStateByTurnId()[turnId] ?? "idle"}
                usageSheetOpen={Boolean(usageSheetOpenByTurnId()[turnId])}
                readOnly={props.readOnly}
                reducedMotion={props.reducedMotion}
                onCopyStateChange={(tid, state) => {
                  copyStateByTurnId.update((prev) => ({ ...prev, [tid]: state }));
                }}
                onUsageSheetOpenChange={(tid, open) => {
                  usageSheetOpenByTurnId.update((prev) => ({ ...prev, [tid]: open }));
                }}
                onRequestRewind={props.onRequestRewind}
                onFork={props.onFork}
              />
            );
          }

          if (display.kind === "tool_group") {
            const open = isGroupExpanded(display.id);
            const hasRunning = display.runningCount > 0;
            const hasFailed = display.failedCount > 0;
            return (
              <Surface
                testID={`timeline-tool-group-${display.id}`}
                variant="card"
                class="gap-2 border border-border/80 px-3 py-2"
              >
                <View class="flex-row items-center justify-between gap-2">
                  <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
                    <StatusRing
                      active={hasRunning}
                      size="sm"
                      reducedMotion={props.reducedMotion}
                    />
                    <Text class="text-xs font-semibold text-foreground">
                      {t("timelineDeep.toolGroupTitle", {
                        count: display.items.length,
                        kind: toolKindDisplayLabel(display.toolKind),
                      })}
                    </Text>
                    {hasRunning ? (
                      <Badge variant="info" size="sm">
                        {t("timelineDeep.toolGroupStatusRunning", { count: display.runningCount })}
                      </Badge>
                    ) : null}
                    {hasFailed ? (
                      <Badge variant="destructive" size="sm">
                        {t("timelineDeep.toolGroupStatusFailed", { count: display.failedCount })}
                      </Badge>
                    ) : null}
                  </View>
                  <Button
                    testID={`timeline-tool-group-toggle-${display.id}`}
                    variant="ghost"
                    size="sm"
                    onPress={() => toggleGroupWithAnchor(display.id)}
                  >
                    {open
                      ? t("timelineDeep.toolGroupHide")
                      : t("timelineDeep.toolGroupShow")}
                  </Button>
                </View>

                {open ? (
                  <View class="gap-1.5 border-l-2 border-border pl-2">
                    {display.items.map((toolItem) => renderToolCallCard(toolItem))}
                  </View>
                ) : null}
              </Surface>
            );
          }

          const entry = display.item;
          const payload = (entry.item && typeof entry.item === "object"
            ? entry.item
            : {}) as Record<string, unknown>;

          if (entry.itemType === "user_message") {
            const text = typeof payload.text === "string" ? payload.text : "";
            const steered = Boolean(payload.steered);
            return (
              <View class="items-end gap-1 pt-2">
                <View class="max-w-4/5 gap-1 rounded-2xl rounded-tr-sm bg-surface-2 px-4 py-2.5">
                  {steered ? (
                    <Badge variant="info" size="sm">
                      {t("timeline.steeredBadge")}
                    </Badge>
                  ) : null}
                  <Text class="text-sm leading-relaxed text-foreground">{text}</Text>
                </View>
                <View
                  testID={`user-msg-actions-${entry.id}`}
                  class="flex-row items-center gap-0.5 pr-1 opacity-75 hover:opacity-100"
                >
                  {text ? (
                    <IconButton
                      testID={`user-msg-copy-${entry.id}`}
                      icon="copy"
                      size="sm"
                      variant="ghost"
                      accessibilityLabel={t("timelineDeep.turnCopy")}
                      onPress={() => {
                        void Clipboard.writeText(text).catch(() => {});
                      }}
                    />
                  ) : null}
                  {!props.readOnly && props.onRequestUserRewind ? (
                    <Menu
                      testID={`user-msg-rewind-menu-${entry.id}`}
                      trigger={
                        <View
                          accessibilityLabel="Rewind message"
                          class="size-6 items-center justify-center rounded-md hover:bg-accent/60"
                        >
                          <Icon name="rotate-ccw" size="sm" tone="muted-foreground" />
                        </View>
                      }
                    >
                      <MenuItem
                        testID={`user-msg-rewind-conversation-${entry.id}`}
                        onSelect={() =>
                          props.onRequestUserRewind?.({
                            seq: entry.seqStart,
                            text,
                            scope: "conversation",
                          })
                        }
                      >
                        Rewind conversation only
                      </MenuItem>
                      <MenuItem
                        testID={`user-msg-rewind-files-${entry.id}`}
                        onSelect={() =>
                          props.onRequestUserRewind?.({
                            seq: entry.seqStart,
                            text,
                            scope: "files",
                          })
                        }
                      >
                        Rewind files only
                      </MenuItem>
                      <MenuItem
                        testID={`user-msg-rewind-both-${entry.id}`}
                        destructive
                        onSelect={() =>
                          props.onRequestUserRewind?.({
                            seq: entry.seqStart,
                            text,
                            scope: "both",
                          })
                        }
                      >
                        Rewind conversation & files
                      </MenuItem>
                    </Menu>
                  ) : null}
                </View>
              </View>
            );
          }

          if (entry.itemType === "assistant_message") {
            const markdown = typeof payload.text === "string" ? payload.text : "";
            const fs = findState();
            const itemMatches = fs.byItem[entry.id];
            const localCurrent = fs.activeItemId === entry.id ? fs.activeLocalIdx : null;
            return (
              <View class="items-start gap-1 py-1">
                <View class="w-full">
                  {/* Note (NSH 0.11.0): `selectable` is per-block, not cross-block.
                      `searchMatches` skips code blocks, formulas, and images. */}
                  <TextView
                    testID={`timeline-markdown-${entry.id}`}
                    markdown={markdown}
                    styles={{
                      root: { fontSize: contentFontSize() },
                      paragraph: { fontSize: contentFontSize() },
                      code: {
                        fontSize: codeFontSize(),
                        ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
                      },
                      codeBlock: {
                        fontSize: codeFontSize(),
                        ...(codeFontFamily() ? { fontFamily: codeFontFamily() } : {}),
                      },
                    }}
                    options={{
                      streaming: true,
                      math: true,
                      alerts: true,
                      links: true,
                      images: true,
                    }}
                    selectable
                    links="report"
                    searchMatches={itemMatches && itemMatches.length > 0 ? itemMatches : undefined}
                    currentSearchMatch={localCurrent}
                    streamingCaret={
                      entry.streaming ? (
                        <StreamingCaret
                          testID="timeline-streaming-caret"
                          reducedMotion={props.reducedMotion}
                        />
                      ) : undefined
                    }
                    codeBlockActions={[{ id: "copy", label: t("timeline.copyCode") }]}
                    renderImage={renderSafeImage}
                    renderCodeBlock={
                      props.renderCodeBlock || hasAnyPluginCodeBlockRenderer()
                        ? (value) => (
                            <PluginCodeBlock
                              value={value}
                              phase={entry.streaming ? "streaming" : "complete"}
                              fallback={props.renderCodeBlock}
                            />
                          )
                        : undefined
                    }
                    renderMath={props.renderMath}
                    renderCustom={props.renderCustom}
                    onLinkPress={(e) => handleLinkPress(e.url)}
                    onImagePress={(e) => {
                      if (isSafeInlineImageUrl(e.image.src)) {
                        openImagePreview(e.image);
                      }
                    }}
                  />
                </View>
              </View>
            );
          }

          if (entry.itemType === "tool_call") {
            return renderToolCallCard(entry);
          }

          if (entry.itemType === "reasoning") {
            const text = typeof payload.text === "string" ? payload.text : "";
            const open = isExpanded(entry.id);
            return (
              <View class="gap-1.5 py-0.5">
                <Button
                  testID={`timeline-reasoning-toggle-${entry.id}`}
                  variant="ghost"
                  size="sm"
                  class="h-6 self-start px-1 py-0"
                  onPress={() => toggleExpandedWithAnchor(entry.id)}
                >
                  <View class="flex-row items-center gap-1.5">
                    <Icon name="brain" size="sm" tone="muted-foreground" />
                    <Text class="text-xs font-medium text-muted-foreground">
                      {t("timeline.reasoningTitle")}
                    </Text>
                    {entry.streaming ? (
                      <ToolShimmer
                        reducedMotion={props.reducedMotion}
                        widthClass="w-10"
                      />
                    ) : null}
                  </View>
                </Button>
                {open ? (
                  <View class="border-l-2 border-border/70 pl-3">
                    <Text class="text-xs leading-relaxed text-muted-foreground">{text}</Text>
                  </View>
                ) : null}
              </View>
            );
          }

          if (entry.itemType === "todo") {
            const todoItems = Array.isArray(payload.items)
              ? (payload.items as Array<Record<string, unknown>>)
              : [];
            return (
              <Surface variant="card" class="gap-1 px-3 py-2">
                <Text class="text-xs font-semibold text-foreground">
                  {t("timeline.tasksTitle")}
                </Text>
                {todoItems.map((todo) => (
                  <Text class="text-xs text-muted-foreground">
                    {`${String(todo.status ?? "pending")}: ${String(todo.title ?? "")}`}
                  </Text>
                ))}
              </Surface>
            );
          }

          if (entry.itemType === "error") {
            return (
              <Surface variant="card" class="gap-2 border border-destructive/40 px-3 py-2">
                <View class="flex-row items-center justify-between gap-2">
                  <Text class="text-xs font-semibold text-destructive">
                    {t("timeline.errorTitle")}
                  </Text>
                  {props.onRetry ? (
                    <Button
                      testID={`timeline-error-retry-${entry.id}`}
                      variant="outline"
                      size="sm"
                      onPress={() => props.onRetry?.()}
                    >
                      Retry
                    </Button>
                  ) : null}
                </View>
                <Text class="text-xs text-foreground">
                  {typeof payload.message === "string" ? payload.message : ""}
                </Text>
              </Surface>
            );
          }

          if (entry.itemType === "notification") {
            return (
              <Surface variant="muted" class="px-3 py-1.5">
                <Text class="text-xs text-muted-foreground">
                  {typeof payload.message === "string" ? payload.message : ""}
                </Text>
              </Surface>
            );
          }

          if (entry.itemType === "plugin") {
            return (
              <TimelinePluginCard
                itemId={entry.id}
                payload={entry.item}
              />
            );
          }

          return (
            <Surface variant="muted" class="px-3 py-1.5">
              <Text class="text-xs text-muted-foreground">
                {entry.itemType === "compaction"
                  ? t("timeline.compactionTitle")
                  : entry.itemType === "provider_switch"
                    ? t("timeline.providerSwitchTitle")
                    : entry.itemType}
              </Text>
            </Surface>
          );
        }}
        </View>
      </View>
    );
  };

  return (
    <View testID={props.testID ?? "agent-timeline"} class="min-h-0 flex-1 bg-background">
      {/* Live status & link-jump feedback bar */}
      {() => {
        const notice = lastLinkNotice();
        const banner = props.statusBanner;
        if (!props.isRunning && !props.gapResyncing && !banner && !notice) {
          return null;
        }
        return (
          <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border bg-muted/40 px-3 py-1.5">
            <View class="flex-row flex-wrap items-center gap-2">
              {props.isRunning ? (
                <RunningIndicator
                  testID="timeline-running-indicator"
                  reducedMotion={props.reducedMotion}
                />
              ) : null}
              {props.gapResyncing ? (
                <StatusPill testID="timeline-gap-resync-pill" size="sm" tone="warning" dot>
                  {t("timeline.resyncingGap")}
                </StatusPill>
              ) : null}
              {banner ? (
                <Text testID="timeline-status-banner" class="text-xs text-muted-foreground">
                  {banner}
                </Text>
              ) : null}
              {notice ? (
                <Text testID="timeline-link-notice" class="text-xs font-medium text-primary">
                  {notice}
                </Text>
              ) : null}
            </View>
            {notice ? (
              <IconButton
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => lastLinkNotice.set(null)}
              />
            ) : null}
          </View>
        );
      }}

      <List
        ref={bindListRef}
        testID="agent-timeline-list"
        each={displayEntries()}
        keyExtractor={(entry) => entry.id}
        alignment="bottom"
        maintainVisibleContentPosition={{
          autoscrollToBottomThreshold: 64,
          animated: false,
        }}
        onScroll={handleTimelineScroll}
        scrollEventThrottle={16}
        loadMoreAtStartThreshold={0.75}
        onLoadMoreAtStart={() => {
          if (props.hasOlder && !props.loadingOlder) {
            props.onLoadOlder?.();
          }
        }}
        estimatedItemSize={96}
        class="min-h-0 flex-1"
        contentClass="py-2"
        header={
          <View class="items-center px-3 py-1.5">
            {() => {
              if (props.loadingOlder) {
                return (
                  <StatusPill size="sm" tone="muted" dot>
                    {t("timeline.loadingEarlierTurns")}
                  </StatusPill>
                );
              }
              if (props.hasOlder) {
                return (
                  <Button
                    testID="timeline-load-earlier-btn"
                    variant="outline"
                    size="sm"
                    onPress={() => props.onLoadOlder?.()}
                  >
                    {t("timeline.loadEarlierTurns")}
                  </Button>
                );
              }
              return null;
            }}
          </View>
        }
        footer={
          <View class="px-3 py-1">
            {() =>
              props.inputTokens != null && props.outputTokens != null ? (
                <Text class="text-right text-xs text-muted-foreground tabular-nums">
                  {t("timeline.usageSummary", {
                    input: props.inputTokens,
                    output: props.outputTokens,
                  })}
                </Text>
              ) : null
            }
          </View>
        }
        empty={
          <View class="flex-1 items-center justify-center p-6">
            <Empty
              icon="sparkles"
              title={t("timeline.emptyTitle")}
              description={t("timeline.emptyDesc")}
            />
          </View>
        }
      >
        {renderRow}
      </List>

      {() =>
        bottomAnchor() === "detached" ? (
          <View class="pointer-events-none absolute bottom-4 left-0 right-0 items-center">
            <Button
              testID="timeline-return-to-bottom"
              variant="outline"
              size="lg"
              accessibilityLabel={t("timeline.returnToBottom")}
              onPress={returnToBottom}
              class="pointer-events-auto size-12 rounded-full border-border bg-popover p-0 shadow-md"
            >
              <Icon name="arrow-down" size="md" tone="foreground" />
            </Button>
          </View>
        ) : null
      }

      {/* Safe inline image click-to-preview modal */}
      <Dialog
        open={previewImage() !== null}
        testID="timeline-image-preview-dialog"
        accessibilityLabel={t("timeline.imagePreviewTitle")}
        reducedMotion={props.reducedMotion}
        onOpenChange={({ open }) => {
          if (!open) closeImagePreview();
        }}
      >
        <View class="min-w-64 gap-3 rounded-lg border border-border bg-popover p-4">
          <View class="flex-row items-center justify-between gap-2">
            <Text role="header" class="text-sm font-semibold text-popover-foreground">
              {previewImage()?.alt || t("timeline.imagePreviewTitle")}
            </Text>
            <Button
              testID="timeline-image-preview-close"
              variant="ghost"
              size="sm"
              onPress={closeImagePreview}
            >
              {t("timeline.imagePreviewClose")}
            </Button>
          </View>
          {() => {
            const img = previewImage();
            if (!img) return null;
            return (
              <Image
                src={img.src}
                accessibilityLabel={img.alt ?? t("timeline.imagePreviewTitle")}
                class="h-48 w-64 self-center rounded-md border border-border bg-muted object-contain"
              />
            );
          }}
        </View>
      </Dialog>
    </View>
  );
}
