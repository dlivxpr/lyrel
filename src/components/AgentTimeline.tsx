import {
  cleanup,
  computed,
  effect,
  Image,
  List,
  platform,
  signal,
  Text,
  View,
  type JSX,
  type ListRef,
} from "nsh";
import { t } from "nsh/i18n";
import type { PaneFindMatchDto, TimelineItemDto } from "lyrel-native";
import { commandBus } from "../actions";
import {
  autoExpandReasoning,
  chatDisplay,
  chatOutlineEnabled,
  contentColumnMaxWidth,
} from "../store";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  LiveElapsed,
  Menu,
  MenuItem,
  StatusPill,
  SyncedLoader,
  TextView,
  type TextViewCodeBlock,
  type TextViewCustomNode,
  type TextViewImage,
  type TextViewImageContext,
  type TextViewMath,
  type TextViewRange,
} from "../ui";
import {
  applyPluginTimelineTransformers,
  listPluginChatFooterItems,
  translatePlugin,
  useLyrel,
} from "../plugins";
import { AttachmentLightbox } from "./AttachmentLightbox";
import {
  buildTimelineDisplayEntries,
  stabilizeDisplayEntries,
  type TimelineDisplayEntry,
  type TurnSummary,
} from "../timeline/activity_aggregator";
import {
  ChatOutlineRail,
  type ChatOutlinePromptItem,
} from "../timeline/ChatOutlineRail";
import {
  classifyDocumentImageLayouts,
  isSafeInlineImageUrl,
  resolveTimelineImagePresentation,
  type TimelineImagePresentation,
} from "../timeline/markdown_image_classifier";
import {
  getBottomAnchorState,
  preserveScrollAnchor,
  type BottomAnchorState,
} from "../timeline/scroll_anchor";
import {
  renderStreamingAssistantMessageRow,
  renderStreamingReasoningRow,
  renderTimelineMessageItem,
  type TimelineMessageRowCallbacks,
} from "../timeline/TimelineMessageRow";
import {
  renderToolCallCard,
  renderToolGroupRow,
  renderTurnSummaryRow,
  type ToolActivityRowCallbacks,
} from "../timeline/ToolActivityRow";
import { TurnFooterBar } from "../timeline/TurnFooterBar";
import {
  formatWorkspaceLinkTarget,
  parseWorkspaceLink,
  type ParsedTimelineLink,
} from "../timeline/workspace_link_parser";

const INLINE_IMAGE_FALLBACK_WIDTH = 96;
const INLINE_IMAGE_FALLBACK_HEIGHT = 32;
const BLOCK_IMAGE_FALLBACK_WIDTH = 320;
const BLOCK_IMAGE_FALLBACK_HEIGHT = 180;

export interface AgentTimelineProps {
  /** Stable ordered timeline items emitted by Rust `TimelineReducer`. */
  items: readonly TimelineItemDto[];
  /** Owning host ID (forwarded to plugin chat footer items). */
  hostId?: string | null;
  /** Owning workspace ID (forwarded to plugin chat footer items). */
  workspaceId?: string;
  /** Owning agent ID (forwarded to plugin chat footer items). */
  agentId?: string;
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
  /** Called when user selects a multi-scope Rewind directly from a user message bubble. */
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
  /** Optional slot rendered inline at the bottom of the centered timeline column (e.g. permission cards). */
  bottomSlot?: JSX.Element;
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
  const timingRevealByTurnId = signal<Record<string, boolean>>({});
  const hoveredToolById = signal<Record<string, boolean>>({});
  const expandedUserMsgById = signal<Record<string, boolean>>({});
  const erroredInlineImageBySrc = signal<Record<string, boolean>>({});
  const activeOutlinePromptId = signal<string | null>(null);
  const previewImage = signal<TextViewImage | null>(null);
  const bottomAnchor = signal<BottomAnchorState>("sticky-bottom");
  const stickyAutoScroll = signal(true);
  let lastDisclosureToggleAt = 0;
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

  let prevDisplayEntries: TimelineDisplayEntry[] = [];
  const displayEntries = computed<TimelineDisplayEntry[]>(() => {
    const transformedItems = applyPluginTimelineTransformers(props.items);
    const next =
      props.groupToolCalls === false
        ? transformedItems.map((item): TimelineDisplayEntry => ({ kind: "item", id: item.id, item }))
        : buildTimelineDisplayEntries(
            transformedItems,
            props.isRunning,
            props.activeTurnId,
            props.showTurnFooters ?? true,
            {
              chatDisplay: chatDisplay(),
              autoExpandReasoning: autoExpandReasoning(),
            },
          );
    prevDisplayEntries = stabilizeDisplayEntries(prevDisplayEntries, next);
    return prevDisplayEntries;
  });

  const outlinePrompts = computed<ChatOutlinePromptItem[]>(() => {
    const list: ChatOutlinePromptItem[] = [];
    const entries = displayEntries();
    for (let i = 0; i < entries.length; i++) {
      const entry = entries[i];
      if (entry.kind === "item" && entry.item.itemType === "user_message") {
        const p = (entry.item.item && typeof entry.item.item === "object"
          ? entry.item.item
          : {}) as Record<string, unknown>;
        const text = typeof p.text === "string" ? p.text.replace(/\s+/g, " ").trim() : "";
        list.push({ id: entry.id, text: text || `Prompt ${list.length + 1}`, displayIndex: i });
      }
    }
    return list;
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
    lastDisclosureToggleAt = Date.now();
    stickyAutoScroll.set(false);
    const apply = () =>
      expandedById.update((prev) => ({
        ...prev,
        [id]: !prev[id],
      }));
    if (bottomAnchor() === "detached" && innerListRef) {
      void preserveScrollAnchor(innerListRef, apply);
    } else {
      apply();
    }
  };

  const toggleGroupWithAnchor = (groupId: string): void => {
    lastDisclosureToggleAt = Date.now();
    stickyAutoScroll.set(false);
    const apply = () =>
      expandedGroupsById.update((prev) => ({
        ...prev,
        [groupId]: !prev[groupId],
      }));
    if (bottomAnchor() === "detached" && innerListRef) {
      void preserveScrollAnchor(innerListRef, apply);
    } else {
      apply();
    }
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

  const createImageLayoutLookup = (getMarkdown: () => string) => {
    let cachedMarkdown: string | null = null;
    let cachedLayouts: Map<string, TimelineImagePresentation> | null = null;
    return (value: TextViewImage): TimelineImagePresentation => {
      const md = getMarkdown();
      if (md !== cachedMarkdown) {
        cachedMarkdown = md;
        cachedLayouts = md.includes("![")
          ? classifyDocumentImageLayouts(TextView.parse(md))
          : null;
      }
      return resolveTimelineImagePresentation(value, cachedLayouts);
    };
  };

  const renderSafeImage = (
    value: TextViewImage,
    _ctx: TextViewImageContext,
    presentation: TimelineImagePresentation = "block",
  ): JSX.Element => {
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

    const imageErrored = () => Boolean(erroredInlineImageBySrc()[value.src]);
    const label = value.alt
      ? `${t("timeline.imagePreviewTitle")}: ${value.alt}`
      : t("timeline.imagePreviewTitle");

    if (presentation === "inline") {
      return (
        <Button
          testID={`timeline-image-preview-trigger-${value.alt ?? "img"}`}
          variant="ghost"
          size="sm"
          accessibilityLabel={label}
          onPress={() => openImagePreview(value)}
          class="h-auto w-auto max-w-full rounded-sm border border-border/60 bg-surface-1 p-0.5 hover:bg-surface-2"
        >
          {() =>
            imageErrored() ? (
              <View class="flex-row items-center gap-1 rounded-sm bg-surface-0 px-1.5 py-0.5">
                <Icon name="image" size="xs" tone="muted-foreground" />
                <Text class="text-xs text-muted-foreground">
                  {value.alt ?? t("message.attachments.imageLoadFailed")}
                </Text>
              </View>
            ) : (
              <Image
                src={value.src}
                accessibilityLabel={value.alt ?? t("timeline.imagePreviewTitle")}
                class="max-w-full rounded-sm"
                style={{
                  width: value.width ?? INLINE_IMAGE_FALLBACK_WIDTH,
                  height: value.height ?? INLINE_IMAGE_FALLBACK_HEIGHT,
                  objectFit: "contain",
                }}
                onError={() =>
                  erroredInlineImageBySrc.update((prev) => ({ ...prev, [value.src]: true }))
                }
              />
            )
          }
        </Button>
      );
    }

    return (
      <Button
        testID={`timeline-image-preview-trigger-${value.alt ?? "img"}`}
        variant="ghost"
        size="sm"
        accessibilityLabel={label}
        onPress={() => openImagePreview(value)}
        class="h-auto w-full max-w-[420px] justify-start overflow-hidden rounded-lg border border-border bg-surface-1 p-1.5 hover:bg-surface-2"
      >
        {() =>
          imageErrored() ? (
            <View class="h-40 w-full items-center justify-center gap-1.5 rounded-md bg-surface-0 px-3">
              <Icon name="image" size="md" tone="muted-foreground" />
              <Text class="text-xs text-muted-foreground">
                {value.alt ?? t("message.attachments.imageLoadFailed")}
              </Text>
            </View>
          ) : (
            <Image
              src={value.src}
              accessibilityLabel={value.alt ?? t("timeline.imagePreviewTitle")}
              class="w-full max-w-full rounded-md"
              style={{
                width: value.width ?? BLOCK_IMAGE_FALLBACK_WIDTH,
                height: value.height ?? BLOCK_IMAGE_FALLBACK_HEIGHT,
                objectFit: "contain",
              }}
              onError={() =>
                erroredInlineImageBySrc.update((prev) => ({ ...prev, [value.src]: true }))
              }
            />
          )
        }
      </Button>
    );
  };

  const bindListRef = (ref: ListRef) => {
    innerListRef = ref;
    props.listRef?.(ref);
  };

  const updateActiveOutlineFromScroll = (
    offsetY: number,
    contentHeight: number,
    viewportHeight: number,
  ) => {
    const prompts = outlinePrompts();
    if (prompts.length === 0) return;
    if (innerListRef?.measureScrollPosition) {
      void innerListRef
        .measureScrollPosition()
        .then((pos) => {
          if (!pos) return;
          let matched = prompts[0];
          for (const p of prompts) {
            if (p.displayIndex <= pos.index) matched = p;
            else break;
          }
          if (matched && activeOutlinePromptId() !== matched.id) {
            activeOutlinePromptId.set(matched.id);
          }
        })
        .catch(() => {});
      return;
    }
    const maxOffset = Math.max(1, contentHeight - viewportHeight);
    const ratio = Math.max(0, Math.min(1, offsetY / maxOffset));
    const idx = Math.min(prompts.length - 1, Math.round(ratio * (prompts.length - 1)));
    const nextId = prompts[idx]?.id ?? null;
    if (nextId && activeOutlinePromptId() !== nextId) {
      activeOutlinePromptId.set(nextId);
    }
  };

  const handleTimelineScroll = (event: {
    offset: { x: number; y: number };
    contentSize: { width: number; height: number };
    size: { width: number; height: number };
  }) => {
    const nextAnchor = getBottomAnchorState({
      offsetY: event.offset.y,
      contentHeight: event.contentSize.height,
      viewportHeight: event.size.height,
      threshold: 64,
    });
    bottomAnchor.set(nextAnchor);
    if (nextAnchor === "sticky-bottom" && Date.now() - lastDisclosureToggleAt > 400) {
      stickyAutoScroll.set(true);
    }
    updateActiveOutlineFromScroll(event.offset.y, event.contentSize.height, event.size.height);
  };

  const returnToBottom = () => {
    stickyAutoScroll.set(true);
    innerListRef?.scrollToEnd({ animated: !props.reducedMotion });
    bottomAnchor.set("sticky-bottom");
  };

  const toolRowCallbacks: ToolActivityRowCallbacks = {
    isExpanded,
    isGroupExpanded,
    hasGroupExpandedKey: (groupId) => groupId in expandedGroupsById(),
    isHovered: (id) => Boolean(hoveredToolById()[id]),
    setHovered: (id, hovered) => hoveredToolById.update((prev) => ({ ...prev, [id]: hovered })),
    toggleExpanded: toggleExpandedWithAnchor,
    toggleGroup: toggleGroupWithAnchor,
    onLinkPress: handleLinkPress,
    get reducedMotion() {
      return props.reducedMotion;
    },
  };

  const messageRowCallbacks: TimelineMessageRowCallbacks = {
    getFindMatches: (itemId) => {
      const list = findState().byItem[itemId];
      return list && list.length > 0 ? list : undefined;
    },
    getCurrentFindMatch: (itemId) => {
      const fs = findState();
      return fs.activeItemId === itemId ? fs.activeLocalIdx : null;
    },
    isExpanded,
    hasExpandedKey: (id) => id in expandedById(),
    isHovered: (id) => Boolean(hoveredToolById()[id]),
    setHovered: (id, hovered) => hoveredToolById.update((prev) => ({ ...prev, [id]: hovered })),
    toggleExpanded: toggleExpandedWithAnchor,
    isUserMsgExpanded: (id) => Boolean(expandedUserMsgById()[id]),
    toggleUserMsgExpanded: (id) =>
      expandedUserMsgById.update((prev) => ({ ...prev, [id]: !prev[id] })),
    createImageLayoutLookup,
    renderSafeImage,
    onLinkPress: handleLinkPress,
    onOpenImagePreview: openImagePreview,
    get renderCodeBlock() {
      return props.renderCodeBlock;
    },
    get renderMath() {
      return props.renderMath;
    },
    get renderCustom() {
      return props.renderCustom;
    },
    get readOnly() {
      return props.readOnly;
    },
    get reducedMotion() {
      return props.reducedMotion;
    },
    get onRequestUserRewind() {
      return props.onRequestUserRewind;
    },
    get onRetry() {
      return props.onRetry;
    },
  };

  // Recycled row renderer: ZERO persistent row UI `signal()` allocations allowed here!
  // Discriminates on `rowSignature` so streaming updates to an `assistant_message` or `reasoning`
  // update reactive props IN-PLACE without unmounting/remounting native `TextView` or buttons.
  const renderRow = (
    entryAccessor: () => TimelineDisplayEntry,
    _index: () => number,
  ): JSX.Element => {
    const colMax = contentColumnMaxWidth();
    const rowSignature = computed(() => {
      const d = entryAccessor();
      return d.kind === "item" ? `item:${d.item.itemType}` : d.kind;
    });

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
            const sig = rowSignature();

            if (sig === "item:assistant_message") {
              return renderStreamingAssistantMessageRow(() => {
                const d = entryAccessor();
                return d.kind === "item" ? d.item : null;
              }, messageRowCallbacks);
            }

            if (sig === "item:reasoning") {
              return renderStreamingReasoningRow(() => {
                const d = entryAccessor();
                return d.kind === "item" ? d.item : null;
              }, messageRowCallbacks);
            }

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
                  timingRevealed={Boolean(timingRevealByTurnId()[turnId])}
                  readOnly={props.readOnly}
                  reducedMotion={props.reducedMotion}
                  onCopyStateChange={(tid, state) => {
                    copyStateByTurnId.update((prev) => ({ ...prev, [tid]: state }));
                  }}
                  onUsageSheetOpenChange={(tid, open) => {
                    usageSheetOpenByTurnId.update((prev) => ({ ...prev, [tid]: open }));
                  }}
                  onTimingRevealChange={(tid, revealed) => {
                    timingRevealByTurnId.update((prev) => ({ ...prev, [tid]: revealed }));
                  }}
                  onRequestRewind={props.onRequestRewind}
                  onFork={props.onFork}
                />
              );
            }

            if (sig === "turn_summary") {
              return renderTurnSummaryRow(() => {
                const d = entryAccessor();
                return d.kind === "turn_summary" ? d : null;
              }, toolRowCallbacks);
            }

            if (display.kind === "tool_group") {
              return renderToolGroupRow(display, toolRowCallbacks);
            }

            if (display.kind !== "item") return null;
            if (display.item.itemType === "tool_call") {
              return renderToolCallCard(display.item, toolRowCallbacks);
            }
            return renderTimelineMessageItem(display.item, messageRowCallbacks);
          }}
        </View>
      </View>
    );
  };

  return (
    <View testID={props.testID ?? "agent-timeline"} class="min-h-0 flex-1 bg-background">
      {/* Transient sync/link notice strip (never covers top List header or messages) */}
      {() => {
        const notice = lastLinkNotice();
        const banner = props.statusBanner;
        if (!props.gapResyncing && !banner && !notice) {
          return null;
        }
        return (
          <View class="shrink-0 items-center px-3 pt-2">
            <View class="flex-row flex-wrap items-center gap-2 rounded-full border border-border-accent bg-surface-1 px-3 py-1 shadow-sm">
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
                <Text testID="timeline-link-notice" class="text-xs font-medium text-brand-accent-bright">
                  {notice}
                </Text>
              ) : null}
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
          </View>
        );
      }}

      {/* Left-gutter ChatOutlineRail (desktop, >= 2 user prompts, when enabled) */}
      {() => {
        if (!platform.desktop || !chatOutlineEnabled()) return null;
        const prompts = outlinePrompts();
        if (prompts.length < 2) return null;
        return (
          <ChatOutlineRail
            prompts={prompts}
            activePromptId={activeOutlinePromptId()}
            reducedMotion={props.reducedMotion}
            onJumpToPrompt={(p) => {
              activeOutlinePromptId.set(p.id);
              innerListRef?.scrollToIndex({
                index: p.displayIndex,
                viewOffset: 16,
                animated: !props.reducedMotion,
              });
            }}
          />
        );
      }}

      <List
        ref={bindListRef}
        testID="agent-timeline-list"
        each={displayEntries()}
        keyExtractor={(entry) => entry.id}
        maintainVisibleContentPosition={
          stickyAutoScroll()
            ? {
                autoscrollToBottomThreshold: 64,
                animated: false,
              }
            : undefined
        }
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
          <View class="items-center px-3 py-1" style={{ minHeight: 24 }}>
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
                    variant="ghost"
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
          <View class="w-full items-center px-5">
            {() => {
              const colMax = contentColumnMaxWidth();
              return (
                <View class="w-full" style={colMax ? { maxWidth: colMax } : undefined}>
                  {() => {
                    const footerItems = listPluginChatFooterItems();
                    if (footerItems.length === 0) return null;
                    return (
                      <View testID="plugin-chat-footer-items" class="w-full min-w-0 gap-1.5 pb-2">
                        {footerItems.map((item) => {
                          let rendered: JSX.Element | null = null;
                          try {
                            rendered = item.render({
                              pluginId: item.pluginId,
                              hostId: props.hostId ?? null,
                              workspaceId: props.workspaceId,
                              agentId: props.agentId ?? "",
                              lyrel: () => useLyrel(),
                              t: (key, params) => translatePlugin(item.pluginId, key, params),
                            });
                          } catch (err) {
                            rendered = (
                              <View
                                testID={`plugin-chat-footer-error-${item.pluginId}-${item.id}`}
                                class="rounded-md border border-destructive/40 bg-destructive/10 px-2.5 py-1.5"
                              >
                                <Text class="text-xs text-destructive">
                                  {err instanceof Error ? err.message : String(err)}
                                </Text>
                              </View>
                            );
                          }
                          if (rendered === null || rendered === undefined) return null;
                          return (
                            <View testID={`plugin-chat-footer-item-${item.pluginId}-${item.id}`}>
                              {rendered}
                            </View>
                          );
                        })}
                      </View>
                    );
                  }}
                  {props.isRunning ? (
                    <View
                      testID="timeline-running-indicator"
                      class="mt-2 flex-row items-center gap-3 pb-8"
                      style={{ minHeight: 24 }}
                    >
                      <SyncedLoader reducedMotion={props.reducedMotion} />
                      {!props.readOnly && props.onFork ? (
                        <Menu
                          testID="turn-inflight-fork-menu"
                          presentation="auto"
                          reducedMotion={props.reducedMotion}
                          trigger={
                            <Button
                              testID="turn-inflight-fork-btn"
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
                            testID="turn-inflight-fork-tab"
                            icon="git-branch"
                            onSelect={() =>
                              props.onFork?.(
                                {
                                  turnId: props.activeTurnId ?? "live",
                                  startSeq: 0,
                                  endSeq: 0,
                                  durationMs: null,
                                  endedAt: null,
                                  copyText: "",
                                  completed: false,
                                },
                                "tab",
                              )
                            }
                          >
                            {t("timelineActions.forkNewTab")}
                          </MenuItem>
                          <MenuItem
                            testID="turn-inflight-fork-workspace"
                            icon="folder"
                            onSelect={() =>
                              props.onFork?.(
                                {
                                  turnId: props.activeTurnId ?? "live",
                                  startSeq: 0,
                                  endSeq: 0,
                                  durationMs: null,
                                  endedAt: null,
                                  copyText: "",
                                  completed: false,
                                },
                                "workspace",
                              )
                            }
                          >
                            {t("timelineActions.forkNewWorkspace")}
                          </MenuItem>
                        </Menu>
                      ) : null}
                      <LiveElapsed />
                    </View>
                  ) : null}
                  {props.bottomSlot ?? null}
                </View>
              );
            }}
          </View>
        }
        empty={
          <View class="flex-1 items-center justify-center p-12">
            <Text class="text-sm text-muted-foreground">{t("timeline.emptyTitle")}</Text>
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
              class="pointer-events-auto size-12 rounded-full border-transparent bg-surface-2 p-0 shadow-sm"
            >
              <Icon name="chevron-down" size="md" tone="foreground" />
            </Button>
          </View>
        ) : null
      }

      <AttachmentLightbox
        source={previewImage() ? { src: previewImage()!.src, alt: previewImage()!.alt } : null}
        reducedMotion={props.reducedMotion}
        onClose={closeImagePreview}
      />
    </View>
  );
}
