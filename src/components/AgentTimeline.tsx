import {
  cleanup,
  Clipboard,
  computed,
  effect,
  Image,
  List,
  platform,
  Scroll,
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
  codeFontFamily,
  codeFontSize,
  contentColumnMaxWidth,
  contentFontSize,
} from "../store";
import {
  Badge,
  Button,
  DiffView,
  Icon,
  IconButton,
  LiveElapsed,
  Menu,
  MenuItem,
  MenuSeparator,
  StatusPill,
  SyncedLoader,
  TextView,
  ToolShimmer,
  type TextViewCodeBlock,
  type TextViewCustomNode,
  type TextViewDocument,
  type TextViewImage,
  type TextViewImageContext,
  type TextViewInline,
  type TextViewMath,
  type TextViewRange,
} from "../ui";
import {
  applyPluginTimelineTransformers,
  hasAnyPluginCodeBlockRenderer,
  listPluginChatFooterItems,
  listPluginMarkdownMatchers,
  matchPluginMarkdownText,
  PluginCodeBlock,
  TimelinePluginCard,
  translatePlugin,
  useLyrel,
} from "../plugins";
import { AttachmentLightbox } from "./AttachmentLightbox";
import {
  ProviderSwitchCard,
  TurnFooterBar,
  type ProviderSwitchContextSummaryDto,
} from "./TimelineCards";
import {
  buildTimelineDisplayEntries,
  classifyDocumentImageLayouts,
  formatWorkspaceLinkTarget,
  getBottomAnchorState,
  isSafeInlineImageUrl,
  parseWorkspaceLink,
  preserveScrollAnchor,
  resolveTimelineImagePresentation,
  stabilizeDisplayEntries,
  summarizeToolCall,
  type BottomAnchorState,
  type ParsedTimelineLink,
  type TimelineDisplayEntry,
  type TimelineImagePresentation,
  type TurnSummary,
} from "./timeline_utils";

const INLINE_IMAGE_FALLBACK_WIDTH = 96;
const INLINE_IMAGE_FALLBACK_HEIGHT = 32;
const BLOCK_IMAGE_FALLBACK_WIDTH = 320;
const BLOCK_IMAGE_FALLBACK_HEIGHT = 180;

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
  /** Optional slot rendered inline at the bottom of the centered timeline column (e.g. permission cards). */
  bottomSlot?: JSX.Element;
  /** Optional stable test identifier. */
  testID?: string;
}

function formatMessageTime(raw?: string | null): string | null {
  if (!raw) return null;
  const date = new Date(raw);
  if (!Number.isFinite(date.getTime())) return null;
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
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
function plainTextToDocument(raw: string): TextViewDocument {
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
  const hoveredOutlineIndex = signal<number | null>(null);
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

  const outlinePrompts = computed(() => {
    const list: Array<{ id: string; text: string; displayIndex: number }> = [];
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
  const outlinePinned = signal(false);
  const outlineHovered = signal(false);
  const outlineOpen = computed(() => outlinePinned() || outlineHovered());
  let outlineHoverTimer: ReturnType<typeof setTimeout> | null = null;
  const clearOutlineHoverTimer = () => {
    if (outlineHoverTimer !== null) {
      clearTimeout(outlineHoverTimer);
      outlineHoverTimer = null;
    }
  };
  cleanup(() => clearOutlineHoverTimer());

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

  const resolveToolIcon = (iconKind: string, open: boolean, failed: boolean) => {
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
  };

  const renderToolCallCard = (entry: TimelineItemDto): JSX.Element => {
    const payload = (entry.item && typeof entry.item === "object"
      ? entry.item
      : {}) as Record<string, unknown>;
    const summary = summarizeToolCall(payload);
    const open = isExpanded(entry.id);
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
            onPress={() => toggleExpandedWithAnchor(entry.id)}
          >
            <View class="flex-row items-center gap-2">
              <Icon name={open ? "chevron-down" : "chevron-right"} size="xs" tone="muted-foreground" />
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

    // Standalone SpeakMessage row (`message.tsx` SpeakMessage)
    if (summary.detailType === "speak") {
      return (
        <View
          testID={`timeline-speak-row-${entry.id}`}
          class="gap-2 py-3"
        >
          <View class="flex-row items-center gap-2">
            <Icon name="mic-vocal" size="xs" tone="muted-foreground" />
            <Text class="text-sm text-muted-foreground">
              {t("message.speak.header")}
            </Text>
          </View>
          <Text class="leading-relaxed text-foreground" style={{ fontSize: contentFontSize() }}>
            {summary.content ?? summary.secondaryLabel ?? summary.detailText}
          </Text>
        </View>
      );
    }

    const hovered = Boolean(hoveredToolById()[entry.id]);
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
        onMouseEnter={() => hoveredToolById.update((prev) => ({ ...prev, [entry.id]: true }))}
        onMouseLeave={() => hoveredToolById.update((prev) => ({ ...prev, [entry.id]: false }))}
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
            onPress={() => toggleExpandedWithAnchor(entry.id)}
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
                  reducedMotion={props.reducedMotion}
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
              onPress={() => handleLinkPress(summary.filePath!)}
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
                reducedMotion={props.reducedMotion}
                class="w-full"
              />
            ) : summary.detailText ? (
              <Text class="font-mono text-xs text-foreground">
                {summary.detailText}
              </Text>
            ) : null}
            {summary.errorText ? (
              <View class="mt-2 gap-1 rounded-md border border-status-danger/40 bg-status-danger-tint px-2.5 py-2">
                <Text class="text-[11px] font-medium text-status-danger">ERROR</Text>
                <Text class="font-mono text-xs text-status-danger">
                  {summary.errorText}
                </Text>
              </View>
            ) : null}
          </View>
        ) : null}
      </View>
    );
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
            const getEntry = () => {
              const d = entryAccessor();
              return d.kind === "item" ? d.item : null;
            };
            const getMarkdown = () => {
              const e = getEntry();
              const p = (e?.item && typeof e.item === "object"
                ? e.item
                : {}) as Record<string, unknown>;
              return typeof p.text === "string" ? p.text : "";
            };
            const getMatches = () => {
              const e = getEntry();
              if (!e) return undefined;
              const list = findState().byItem[e.id];
              return list && list.length > 0 ? list : undefined;
            };
            const getCurrentMatch = () => {
              const e = getEntry();
              if (!e) return null;
              const fs = findState();
              return fs.activeItemId === e.id ? fs.activeLocalIdx : null;
            };
            const resolveImageLayout = createImageLayoutLookup(getMarkdown);
            return (
              <View class="items-start gap-1 py-1">
                <View class="w-full">
                  <TextView
                    testID={`timeline-markdown-${getEntry()?.id ?? ""}`}
                    markdown={getMarkdown()}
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
                    searchMatches={getMatches()}
                    currentSearchMatch={getCurrentMatch()}
                    codeBlockActions={[{ id: "copy", label: t("timeline.copyCode") }]}
                    renderImage={(value, ctx) =>
                      renderSafeImage(value, ctx, resolveImageLayout(value))
                    }
                    renderCodeBlock={
                      props.renderCodeBlock || hasAnyPluginCodeBlockRenderer()
                        ? (value) => (
                            <PluginCodeBlock
                              value={value}
                              phase={getEntry()?.streaming ? "streaming" : "complete"}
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
                {() => {
                  if (listPluginMarkdownMatchers().length === 0) return null;
                  const md = getMarkdown();
                  if (!md) return null;
                  const matches = matchPluginMarkdownText(md);
                  if (matches.length === 0) return null;
                  const itemId = getEntry()?.id ?? "";
                  return (
                    <View
                      testID={`timeline-markdown-matches-${itemId}`}
                      class="flex-row flex-wrap items-center gap-1.5 pt-1"
                    >
                      {matches.map((m) => {
                        try {
                          return m.render(m);
                        } catch {
                          return null;
                        }
                      })}
                    </View>
                  );
                }}
              </View>
            );
          }

          if (sig === "item:reasoning") {
            const getEntry = () => {
              const d = entryAccessor();
              return d.kind === "item" ? d.item : null;
            };
            const getText = () => {
              const e = getEntry();
              const p = (e?.item && typeof e.item === "object"
                ? e.item
                : {}) as Record<string, unknown>;
              return typeof p.text === "string" ? p.text : "";
            };
            const isOpen = () => {
              const e = getEntry();
              if (!e) return false;
              return e.id in expandedById() ? isExpanded(e.id) : autoExpandReasoning();
            };
            return (
              <View
                class="w-full py-0.5"
                onMouseEnter={() => {
                  const e = getEntry();
                  if (e) hoveredToolById.update((prev) => ({ ...prev, [e.id]: true }));
                }}
                onMouseLeave={() => {
                  const e = getEntry();
                  if (e) hoveredToolById.update((prev) => ({ ...prev, [e.id]: false }));
                }}
              >
                <Button
                  testID={`timeline-reasoning-toggle-${getEntry()?.id ?? ""}`}
                  variant="ghost"
                  size="sm"
                  class={
                    isOpen()
                      ? "h-8 w-full justify-start rounded-t-lg rounded-b-none border border-border bg-surface-hover px-2.5 py-0 hover:bg-surface-hover"
                      : "h-8 self-start rounded-lg border border-transparent px-2 py-0 hover:bg-surface-hover"
                  }
                  onPress={() => {
                    const e = getEntry();
                    if (e) toggleExpandedWithAnchor(e.id);
                  }}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon
                      name={
                        isOpen()
                          ? "chevron-down"
                          : getEntry() && hoveredToolById()[getEntry()!.id]
                            ? "chevron-right"
                            : "brain"
                      }
                      size="xs"
                      tone={isOpen() ? "foreground" : "muted-foreground"}
                    />
                    <Text class={`text-sm ${isOpen() ? "text-foreground" : "text-muted-foreground"}`}>
                      {t("timeline.thoughtSummary")}
                    </Text>
                    {() =>
                      getEntry()?.streaming ? (
                        <ToolShimmer
                          reducedMotion={props.reducedMotion}
                          widthClass="w-10"
                        />
                      ) : null
                    }
                  </View>
                </Button>
                {() =>
                  isOpen() ? (
                    <View
                      testID={`timeline-reasoning-body-${getEntry()?.id ?? ""}`}
                      class="w-full overflow-hidden rounded-b-lg rounded-t-none border border-t-0 border-border bg-surface-1 px-3.5 py-3"
                    >
                      <TextView
                        document={plainTextToDocument(getText())}
                        classes={{
                          root: "text-[13px] text-muted-foreground",
                          paragraph: "text-[13px] text-muted-foreground",
                        }}
                        selectable
                      />
                    </View>
                  ) : null
                }
              </View>
            );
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
            const getSummary = () => {
              const d = entryAccessor();
              return d.kind === "turn_summary" ? d : null;
            };
            const isThoughtOnly = () => {
              const s = getSummary();
              return Boolean(
                s && s.items.length > 0 && s.items.every((w) => w.itemType === "reasoning"),
              );
            };
            const isOpen = () => {
              const s = getSummary();
              if (!s) return false;
              return s.id in expandedGroupsById()
                ? isGroupExpanded(s.id)
                : isThoughtOnly()
                  ? autoExpandReasoning()
                  : false;
            };
            const isHovered = () => {
              const s = getSummary();
              return Boolean(s && hoveredToolById()[s.id]);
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
                  if (s) hoveredToolById.update((prev) => ({ ...prev, [s.id]: true }));
                }}
                onMouseLeave={() => {
                  const s = getSummary();
                  if (s) hoveredToolById.update((prev) => ({ ...prev, [s.id]: false }));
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
                    if (s) toggleGroupWithAnchor(s.id);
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
                      tone={
                        hasFailed()
                          ? "status-danger"
                          : isActive()
                            ? "foreground"
                            : "muted-foreground"
                      }
                    />
                    <Text class={`text-sm ${isActive() ? "text-foreground" : "text-muted-foreground"}`}>
                      {label()}
                    </Text>
                    {() =>
                      hasRunning() ? (
                        <ToolShimmer reducedMotion={props.reducedMotion} widthClass="w-10" />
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
                        return renderToolCallCard(w);
                      })}
                    </View>
                  );
                }}
              </View>
            );
          }

          if (display.kind === "tool_group") {
            const open = isGroupExpanded(display.id);
            const hovered = Boolean(hoveredToolById()[display.id]);
            const isActive = open || hovered;
            const hasRunning = display.runningCount > 0;
            const hasFailed = display.failedCount > 0;
            return (
              <View
                testID={`timeline-tool-group-${display.id}`}
                class="gap-1 py-0.5"
                onMouseEnter={() =>
                  hoveredToolById.update((prev) => ({ ...prev, [display.id]: true }))
                }
                onMouseLeave={() =>
                  hoveredToolById.update((prev) => ({ ...prev, [display.id]: false }))
                }
              >
                <Button
                  testID={`timeline-tool-group-toggle-${display.id}`}
                  variant="ghost"
                  size="sm"
                  class={`h-7 self-start rounded-full px-2 py-0 ${
                    open ? "bg-surface-hover" : "hover:bg-surface-hover"
                  }`}
                  onPress={() => toggleGroupWithAnchor(display.id)}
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
                        t("timelineDeep.toolGroupTitle", {
                          count: display.items.length,
                          kind: toolKindDisplayLabel(display.toolKind),
                        })}
                    </Text>
                    {hasRunning ? (
                      <ToolShimmer reducedMotion={props.reducedMotion} widthClass="w-10" />
                    ) : null}
                  </View>
                </Button>

                {open ? (
                  <View class="ml-px gap-0.5 border-l border-border pl-[19px]">
                    {display.items.map((toolItem) =>
                      toolItem.itemType === "reasoning" ? (
                        <View class="py-1">
                          <Text class="text-xs text-muted-foreground">
                            {typeof (toolItem.item as Record<string, unknown> | undefined)?.text ===
                            "string"
                              ? String((toolItem.item as Record<string, unknown>).text)
                              : ""}
                          </Text>
                        </View>
                      ) : (
                        renderToolCallCard(toolItem)
                      ),
                    )}
                  </View>
                ) : null}
              </View>
            );
          }

          if (display.kind !== "item") return null;
          const entry = display.item;
          const payload = (entry.item && typeof entry.item === "object"
            ? entry.item
            : {}) as Record<string, unknown>;

          if (entry.itemType === "user_message") {
            const text = typeof payload.text === "string" ? payload.text : "";
            const timeLabel = formatMessageTime(entry.timestamp);
            const isLongPrompt = text.length > 420 || text.split("\n").length > 8;
            const promptExpanded = Boolean(expandedUserMsgById()[entry.id]);
            return (
              <View class="group items-end gap-1.5 pt-4">
                <View class="max-w-full gap-1.5 rounded-2xl rounded-tr-sm bg-surface-3 px-4 py-4">
                  <View
                    class={isLongPrompt && !promptExpanded ? "relative overflow-hidden" : undefined}
                    style={isLongPrompt && !promptExpanded ? { maxHeight: 160 } : undefined}
                  >
                    <Text
                      class="leading-relaxed text-foreground"
                      style={{ fontSize: contentFontSize() }}
                    >
                      {text}
                    </Text>
                    {isLongPrompt && !promptExpanded ? (
                      <View
                        testID={`user-msg-preview-fade-${entry.id}`}
                        class="pointer-events-none absolute inset-x-0 bottom-0 h-10 bg-linear-to-b from-transparent to-surface-3"
                      />
                    ) : null}
                  </View>
                  {isLongPrompt ? (
                    <Button
                      testID={`user-msg-preview-toggle-${entry.id}`}
                      variant="ghost"
                      size="sm"
                      class="h-6 self-start px-0 text-xs text-muted-foreground hover:bg-transparent hover:text-foreground"
                      onPress={() =>
                        expandedUserMsgById.update((prev) => ({
                          ...prev,
                          [entry.id]: !prev[entry.id],
                        }))
                      }
                    >
                      {promptExpanded ? t("turnSummary.showLess") : t("turnSummary.showMore")}
                    </Button>
                  ) : null}
                </View>
                <View
                  testID={`user-msg-actions-${entry.id}`}
                  class={`mt-0.5 flex-row items-center gap-2 pr-1 ${
                    platform.desktop
                      ? "opacity-0 group-hover:opacity-100 focus-within:opacity-100"
                      : "opacity-100"
                  }`}
                  style={{ minHeight: 24 }}
                >
                  {timeLabel ? (
                    <Text class="pr-1 text-[13px] text-muted-foreground tabular-nums">
                      {timeLabel}
                    </Text>
                  ) : null}
                  {!props.readOnly && props.onRequestUserRewind ? (
                    <Menu
                      testID={`user-msg-rewind-menu-${entry.id}`}
                      trigger={
                        <View
                          accessibilityLabel={t("timelineDeep.rewindAction")}
                          class="size-6 items-center justify-center rounded-md hover:bg-surface-hover"
                        >
                          <Icon name="undo-2" size="sm" tone="muted-foreground" />
                        </View>
                      }
                    >
                      <MenuItem disabled>
                        <Text class="text-xs text-muted-foreground">
                          {t("rewind.warning")}
                        </Text>
                      </MenuItem>
                      <MenuSeparator />
                      <MenuItem
                        testID={`user-msg-rewind-conversation-${entry.id}`}
                        icon="message-square"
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
                        icon="file-text"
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
                        icon="layers"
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
                </View>
              </View>
            );
          }

          if (entry.itemType === "assistant_message") {
            const markdown = typeof payload.text === "string" ? payload.text : "";
            const fs = findState();
            const itemMatches = fs.byItem[entry.id];
            const localCurrent = fs.activeItemId === entry.id ? fs.activeLocalIdx : null;
            const resolveImageLayout = createImageLayoutLookup(() => markdown);
            return (
              <View class="items-start gap-1 py-1">
                <View class="w-full">
                  {/* Note (NSH 0.12.0): `selectable` is per-block, not cross-block.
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
                    codeBlockActions={[{ id: "copy", label: t("timeline.copyCode") }]}
                    renderImage={(value, ctx) =>
                      renderSafeImage(value, ctx, resolveImageLayout(value))
                    }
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
                {() => {
                  if (listPluginMarkdownMatchers().length === 0 || !markdown) return null;
                  const matches = matchPluginMarkdownText(markdown);
                  if (matches.length === 0) return null;
                  return (
                    <View
                      testID={`timeline-markdown-matches-${entry.id}`}
                      class="flex-row flex-wrap items-center gap-1.5 pt-1"
                    >
                      {matches.map((m) => {
                        try {
                          return m.render(m);
                        } catch {
                          return null;
                        }
                      })}
                    </View>
                  );
                }}
              </View>
            );
          }

          if (entry.itemType === "tool_call") {
            return renderToolCallCard(entry);
          }

          if (entry.itemType === "reasoning") {
            const text = typeof payload.text === "string" ? payload.text : "";
            const open =
              entry.id in expandedById() ? isExpanded(entry.id) : autoExpandReasoning();
            return (
              <View class="gap-1 py-0.5">
                <Button
                  testID={`timeline-reasoning-toggle-${entry.id}`}
                  variant="ghost"
                  size="sm"
                  class="h-7 self-start rounded-lg px-2 py-0 hover:bg-surface-hover"
                  onPress={() => toggleExpandedWithAnchor(entry.id)}
                >
                  <View class="flex-row items-center gap-2">
                    <Icon
                      name={open ? "chevron-down" : "brain"}
                      size="xs"
                      tone={open ? "foreground" : "muted-foreground"}
                    />
                    <Text class={`text-sm ${open ? "text-foreground" : "text-muted-foreground"}`}>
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
                  <View class="ml-2 border-l border-border pl-4 py-1">
                    <Text class="text-sm leading-relaxed text-muted-foreground">
                      {text}
                    </Text>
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
              <View class="gap-1 py-1">
                <Text class="text-xs font-medium text-muted-foreground">
                  {t("timeline.tasksTitle")}
                </Text>
                {todoItems.map((todo) => {
                  const statusStr = String(todo.status ?? (todo.completed ? "completed" : "pending"));
                  const isDone = statusStr === "completed" || Boolean(todo.completed);
                  const isActive = statusStr === "in_progress";
                  const label = String(todo.text ?? todo.title ?? "");
                  return (
                    <View class="flex-row items-center gap-2 py-0.5">
                      <Icon
                        name={isDone ? "circle-check" : isActive ? "circle-dot" : "circle"}
                        size="sm"
                        tone={isActive ? "status-dot-running" : "foreground-extra-muted"}
                      />
                      <Text
                        class={`text-sm ${
                          isDone
                            ? "text-foreground-extra-muted line-through"
                            : isActive
                              ? "text-foreground"
                              : "text-muted-foreground"
                        }`}
                      >
                        {isActive && typeof todo.activeForm === "string" ? todo.activeForm : label}
                      </Text>
                    </View>
                  );
                })}
              </View>
            );
          }

          if (entry.itemType === "error") {
            return (
              <View class="flex-row items-start gap-2.5 rounded-md bg-status-danger-tint px-3 py-2.5">
                <Icon name="alert-circle" size="sm" tone="status-danger" />
                <View class="min-w-0 flex-1 gap-1">
                  <Text class="text-sm text-foreground">
                    {typeof payload.message === "string" ? payload.message : t("timeline.errorTitle")}
                  </Text>
                  {props.onRetry ? (
                    <Button
                      testID={`timeline-error-retry-${entry.id}`}
                      variant="outline"
                      size="sm"
                      onPress={() => props.onRetry?.()}
                      class="self-start"
                    >
                      Retry
                    </Button>
                  ) : null}
                </View>
              </View>
            );
          }

          if (entry.itemType === "notification") {
            const level = typeof payload.level === "string" ? payload.level : "info";
            const bgClass =
              level === "error"
                ? "bg-status-danger-tint"
                : level === "warning"
                  ? "bg-status-warning-tint"
                  : "bg-info/10";
            const iconName =
              level === "error"
                ? ("alert-circle" as const)
                : level === "warning"
                  ? ("triangle-alert" as const)
                  : ("info" as const);
            const iconTone =
              level === "error"
                ? ("status-danger" as const)
                : level === "warning"
                  ? ("warning" as const)
                  : ("info" as const);
            return (
              <View class={`flex-row items-start gap-2.5 rounded-md px-3 py-2.5 ${bgClass}`}>
                <Icon name={iconName} size="sm" tone={iconTone} />
                <Text class="min-w-0 flex-1 text-sm text-foreground">
                  {typeof payload.message === "string" ? payload.message : ""}
                </Text>
              </View>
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

          if (entry.itemType === "provider_switch") {
            const fromP = typeof payload.fromProvider === "string" ? payload.fromProvider : "";
            const toP = typeof payload.toProvider === "string" ? payload.toProvider : "";
            const fromM = typeof payload.fromModel === "string" ? payload.fromModel : null;
            const toM = typeof payload.toModel === "string" ? payload.toModel : null;
            const ctxRaw =
              payload.context && typeof payload.context === "object"
                ? (payload.context as Record<string, unknown>)
                : null;
            const ctx: ProviderSwitchContextSummaryDto | null =
              ctxRaw && typeof ctxRaw.includedItems === "number"
                ? {
                    includedItems: ctxRaw.includedItems,
                    charCount: typeof ctxRaw.charCount === "number" ? ctxRaw.charCount : 0,
                    budgetChars: typeof ctxRaw.budgetChars === "number" ? ctxRaw.budgetChars : 0,
                    truncated: Boolean(ctxRaw.truncated),
                    omittedReasons: Array.isArray(ctxRaw.omittedReasons)
                      ? (ctxRaw.omittedReasons.filter((r) => typeof r === "string") as string[])
                      : undefined,
                  }
                : null;
            return (
              <ProviderSwitchCard
                id={entry.id}
                fromProvider={fromP}
                toProvider={toP}
                fromModel={fromM}
                toModel={toM}
                context={ctx}
                expanded={isExpanded(entry.id)}
                onToggleExpand={(id) => toggleExpandedWithAnchor(id)}
              />
            );
          }

          const isCompaction = entry.itemType === "compaction";
          const markerLabel = isCompaction
            ? t("timeline.compactionTitle")
            : entry.itemType;
          return (
            <View class="flex-row items-center gap-3 py-2">
              <View class="h-px flex-1 bg-border" />
              <View class="flex-row items-center gap-1.5">
                {isCompaction ? (
                  <Icon name="scissors" size="xs" tone="muted-foreground" />
                ) : null}
                <Text class="text-[13px] text-muted-foreground">{markerLabel}</Text>
              </View>
              <View class="h-px flex-1 bg-border" />
            </View>
          );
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
          <View
            testID="chat-outline-rail-lane"
            class="pointer-events-none absolute bottom-20 left-2 top-14 z-10 justify-center"
          >
            <View
              testID="chat-outline-rail"
              class="pointer-events-auto flex-row items-center"
              onMouseEnter={() => {
                clearOutlineHoverTimer();
                outlineHovered.set(true);
              }}
              onMouseLeave={() => {
                clearOutlineHoverTimer();
                outlineHoverTimer = setTimeout(() => {
                  outlineHoverTimer = null;
                  outlineHovered.set(false);
                }, 140);
              }}
            >
              <Button
                testID="chat-outline-ticks"
                variant="ghost"
                size="sm"
                accessibilityLabel="Chat outline"
                onPress={() => outlinePinned.update((v) => !v)}
                class="gap-1.5 rounded-md bg-transparent px-1.5 py-2 hover:bg-surface-hover"
              >
                <View class="items-start gap-1.5">
                  {(() => {
                    const visiblePrompts = prompts.slice(-24);
                    const trackedId = activeOutlinePromptId();
                    const fallbackActiveId = visiblePrompts[visiblePrompts.length - 1]?.id ?? null;
                    const resolvedActiveId =
                      trackedId && visiblePrompts.some((vp) => vp.id === trackedId)
                        ? trackedId
                        : fallbackActiveId;
                    return visiblePrompts.map((p, idx) => {
                      const isCurrent = p.id === resolvedActiveId;
                      const isHov = hoveredOutlineIndex() === idx;
                      return (
                        <View
                          onMouseEnter={() => hoveredOutlineIndex.set(idx)}
                          onMouseLeave={() => hoveredOutlineIndex.set(null)}
                          class={`h-[2px] rounded-full ${
                            isHov
                              ? "w-[26px] bg-foreground"
                              : isCurrent
                                ? "w-[18px] bg-foreground-extra-muted"
                                : "w-[10px] bg-tree-guide"
                          }`}
                        />
                      );
                    });
                  })()}
                </View>
              </Button>
              {() =>
                outlineOpen() ? (
                  <View
                    testID="chat-outline-popover"
                    class="ml-1.5 w-[280px] overflow-hidden rounded-lg border border-border-accent bg-surface-1 p-1.5 shadow-lg"
                    style={{ maxHeight: 308 }}
                  >
                    <Scroll class="max-h-[296px]">
                      <View class="gap-0.5">
                        {prompts.map((p) => (
                          <Button
                            testID={`chat-outline-item-${p.id}`}
                            variant="ghost"
                            size="sm"
                            onPress={() => {
                              activeOutlinePromptId.set(p.id);
                              innerListRef?.scrollToIndex({
                                index: p.displayIndex,
                                viewOffset: 16,
                                animated: !props.reducedMotion,
                              });
                              outlinePinned.set(false);
                              outlineHovered.set(false);
                            }}
                            class="h-7 w-full min-w-0 justify-start overflow-hidden rounded-md px-2 hover:bg-surface-2"
                          >
                            <View class="min-w-0 flex-1 overflow-hidden">
                              <Text
                                class="w-full truncate text-xs text-foreground"
                                style={{ numberOfLines: 1, textOverflow: "ellipsis" }}
                              >
                                {p.text}
                              </Text>
                            </View>
                          </Button>
                        ))}
                      </View>
                    </Scroll>
                  </View>
                ) : null
              }
            </View>
          </View>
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
                <View
                  class="w-full"
                  style={colMax ? { maxWidth: colMax } : undefined}
                >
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
                              accessibilityLabel={t("timelineDeep.forkAction")}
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
                            {t("timelineDeep.forkNewTab")}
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
                            {t("timelineDeep.forkNewWorkspace")}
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

      {/* Paseo-aligned AttachmentLightbox modal */}
      <AttachmentLightbox
        source={previewImage() ? { src: previewImage()!.src, alt: previewImage()!.alt } : null}
        reducedMotion={props.reducedMotion}
        onClose={closeImagePreview}
      />
    </View>
  );
}
