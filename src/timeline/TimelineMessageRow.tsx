import { Clipboard, platform, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import type { TimelineItemDto } from "lyrel-native";
import {
  autoExpandReasoning,
  codeFontFamily,
  codeFontSize,
  contentFontSize,
} from "../store";
import {
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  MenuSeparator,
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
  hasAnyPluginCodeBlockRenderer,
  listPluginMarkdownMatchers,
  matchPluginMarkdownText,
  PluginCodeBlock,
  TimelinePluginCard,
} from "../plugins";
import {
  isSafeInlineImageUrl,
  type TimelineImagePresentation,
} from "./markdown_image_classifier";
import {
  ProviderSwitchCard,
  type ProviderSwitchContextSummaryDto,
} from "./ProviderSwitchCard";
import { plainTextToDocument } from "./ToolActivityRow";

function formatMessageTime(raw?: string | null): string | null {
  if (!raw) return null;
  const date = new Date(raw);
  if (!Number.isFinite(date.getTime())) return null;
  return `${String(date.getHours()).padStart(2, "0")}:${String(date.getMinutes()).padStart(2, "0")}`;
}

export interface TimelineMessageRowCallbacks {
  getFindMatches: (itemId: string) => TextViewRange[] | undefined;
  getCurrentFindMatch: (itemId: string) => number | null;
  isExpanded: (id: string) => boolean;
  hasExpandedKey: (id: string) => boolean;
  isHovered: (id: string) => boolean;
  setHovered: (id: string, hovered: boolean) => void;
  toggleExpanded: (id: string) => void;
  isUserMsgExpanded: (id: string) => boolean;
  toggleUserMsgExpanded: (id: string) => void;
  createImageLayoutLookup: (
    getMarkdown: () => string,
  ) => (value: TextViewImage) => TimelineImagePresentation;
  renderSafeImage: (
    value: TextViewImage,
    ctx: TextViewImageContext,
    presentation: TimelineImagePresentation,
  ) => JSX.Element;
  onLinkPress: (rawUrl: string) => void;
  onOpenImagePreview: (image: TextViewImage) => void;
  renderCodeBlock?: (value: TextViewCodeBlock) => JSX.Element;
  renderMath?: (value: TextViewMath) => JSX.Element;
  renderCustom?: (value: TextViewCustomNode) => JSX.Element;
  readOnly?: boolean;
  reducedMotion?: boolean;
  onRequestUserRewind?: (input: {
    seq: number;
    text: string;
    scope: "conversation" | "files" | "both";
  }) => void;
  onRetry?: () => void;
}

/**
 * Stateless recycled-List renderer for reactive `assistant_message` streaming updates.
 * Updates reactive props in-place without remounting native `TextView`.
 */
export function renderStreamingAssistantMessageRow(
  getEntry: () => TimelineItemDto | null,
  ctx: TimelineMessageRowCallbacks,
): JSX.Element {
  const getMarkdown = () => {
    const e = getEntry();
    const p = (e?.item && typeof e.item === "object" ? e.item : {}) as Record<string, unknown>;
    return typeof p.text === "string" ? p.text : "";
  };
  const getMatches = () => {
    const e = getEntry();
    return e ? ctx.getFindMatches(e.id) : undefined;
  };
  const getCurrentMatch = () => {
    const e = getEntry();
    return e ? ctx.getCurrentFindMatch(e.id) : null;
  };
  const resolveImageLayout = ctx.createImageLayoutLookup(getMarkdown);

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
          renderImage={(value, imageCtx) =>
            ctx.renderSafeImage(value, imageCtx, resolveImageLayout(value))
          }
          renderCodeBlock={
            ctx.renderCodeBlock || hasAnyPluginCodeBlockRenderer()
              ? (value) => (
                  <PluginCodeBlock
                    value={value}
                    phase={getEntry()?.streaming ? "streaming" : "complete"}
                    fallback={ctx.renderCodeBlock}
                  />
                )
              : undefined
          }
          renderMath={ctx.renderMath}
          renderCustom={ctx.renderCustom}
          onLinkPress={(e) => ctx.onLinkPress(e.url)}
          onImagePress={(e) => {
            if (isSafeInlineImageUrl(e.image.src)) {
              ctx.onOpenImagePreview(e.image);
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

/**
 * Stateless recycled-List renderer for reactive `reasoning` streaming updates.
 */
export function renderStreamingReasoningRow(
  getEntry: () => TimelineItemDto | null,
  ctx: TimelineMessageRowCallbacks,
): JSX.Element {
  const getText = () => {
    const e = getEntry();
    const p = (e?.item && typeof e.item === "object" ? e.item : {}) as Record<string, unknown>;
    return typeof p.text === "string" ? p.text : "";
  };
  const isOpen = () => {
    const e = getEntry();
    if (!e) return false;
    return ctx.hasExpandedKey(e.id) ? ctx.isExpanded(e.id) : autoExpandReasoning();
  };

  return (
    <View
      class="w-full py-0.5"
      onMouseEnter={() => {
        const e = getEntry();
        if (e) ctx.setHovered(e.id, true);
      }}
      onMouseLeave={() => {
        const e = getEntry();
        if (e) ctx.setHovered(e.id, false);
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
          if (e) ctx.toggleExpanded(e.id);
        }}
      >
        <View class="flex-row items-center gap-2">
          <Icon
            name={
              isOpen()
                ? "chevron-down"
                : getEntry() && ctx.isHovered(getEntry()!.id)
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
              <ToolShimmer reducedMotion={ctx.reducedMotion} widthClass="w-10" />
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

/**
 * Stateless recycled-List renderer for non-streaming message/marker timeline items
 * (`user_message`, `assistant_message`, `reasoning`, `todo`, `error`, `notification`,
 * `plugin`, `provider_switch`, `compaction`).
 */
export function renderTimelineMessageItem(
  entry: TimelineItemDto,
  ctx: TimelineMessageRowCallbacks,
): JSX.Element {
  const payload = (entry.item && typeof entry.item === "object"
    ? entry.item
    : {}) as Record<string, unknown>;

  if (entry.itemType === "user_message") {
    const text = typeof payload.text === "string" ? payload.text : "";
    const timeLabel = formatMessageTime(entry.timestamp);
    const isLongPrompt = text.length > 420 || text.split("\n").length > 8;
    const promptExpanded = ctx.isUserMsgExpanded(entry.id);
    return (
      <View class="group items-end gap-1.5 pt-4">
        <View class="max-w-full gap-1.5 rounded-2xl rounded-tr-sm bg-surface-3 px-4 py-4">
          <View
            class={isLongPrompt && !promptExpanded ? "relative overflow-hidden" : undefined}
            style={isLongPrompt && !promptExpanded ? { maxHeight: 160 } : undefined}
          >
            <Text class="leading-relaxed text-foreground" style={{ fontSize: contentFontSize() }}>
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
              onPress={() => ctx.toggleUserMsgExpanded(entry.id)}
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
            <Text class="pr-1 text-[13px] text-muted-foreground tabular-nums">{timeLabel}</Text>
          ) : null}
          {!ctx.readOnly && ctx.onRequestUserRewind ? (
            <Menu
              testID={`user-msg-rewind-menu-${entry.id}`}
              trigger={
                <View
                  accessibilityLabel={t("timelineActions.rewindAction")}
                  class="size-6 items-center justify-center rounded-md hover:bg-surface-hover"
                >
                  <Icon name="undo-2" size="sm" tone="muted-foreground" />
                </View>
              }
            >
              <MenuItem disabled>
                <Text class="text-xs text-muted-foreground">{t("rewind.warning")}</Text>
              </MenuItem>
              <MenuSeparator />
              <MenuItem
                testID={`user-msg-rewind-conversation-${entry.id}`}
                icon="message-square"
                onSelect={() =>
                  ctx.onRequestUserRewind?.({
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
                  ctx.onRequestUserRewind?.({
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
                  ctx.onRequestUserRewind?.({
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
              accessibilityLabel={t("timelineActions.turnCopy")}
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
    const itemMatches = ctx.getFindMatches(entry.id);
    const localCurrent = ctx.getCurrentFindMatch(entry.id);
    const resolveImageLayout = ctx.createImageLayoutLookup(() => markdown);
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
            searchMatches={itemMatches}
            currentSearchMatch={localCurrent}
            codeBlockActions={[{ id: "copy", label: t("timeline.copyCode") }]}
            renderImage={(value, imageCtx) =>
              ctx.renderSafeImage(value, imageCtx, resolveImageLayout(value))
            }
            renderCodeBlock={
              ctx.renderCodeBlock || hasAnyPluginCodeBlockRenderer()
                ? (value) => (
                    <PluginCodeBlock
                      value={value}
                      phase={entry.streaming ? "streaming" : "complete"}
                      fallback={ctx.renderCodeBlock}
                    />
                  )
                : undefined
            }
            renderMath={ctx.renderMath}
            renderCustom={ctx.renderCustom}
            onLinkPress={(e) => ctx.onLinkPress(e.url)}
            onImagePress={(e) => {
              if (isSafeInlineImageUrl(e.image.src)) {
                ctx.onOpenImagePreview(e.image);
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

  if (entry.itemType === "reasoning") {
    const text = typeof payload.text === "string" ? payload.text : "";
    const open = ctx.hasExpandedKey(entry.id)
      ? ctx.isExpanded(entry.id)
      : autoExpandReasoning();
    return (
      <View class="gap-1 py-0.5">
        <Button
          testID={`timeline-reasoning-toggle-${entry.id}`}
          variant="ghost"
          size="sm"
          class="h-7 self-start rounded-lg px-2 py-0 hover:bg-surface-hover"
          onPress={() => ctx.toggleExpanded(entry.id)}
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
              <ToolShimmer reducedMotion={ctx.reducedMotion} widthClass="w-10" />
            ) : null}
          </View>
        </Button>
        {open ? (
          <View class="ml-2 border-l border-border pl-4 py-1">
            <Text class="text-sm leading-relaxed text-muted-foreground">{text}</Text>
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
        <Text class="text-xs font-medium text-muted-foreground">{t("timeline.tasksTitle")}</Text>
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
          {ctx.onRetry ? (
            <Button
              testID={`timeline-error-retry-${entry.id}`}
              variant="outline"
              size="sm"
              onPress={() => ctx.onRetry?.()}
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
    return <TimelinePluginCard itemId={entry.id} payload={entry.item} />;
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
    const switchCtx: ProviderSwitchContextSummaryDto | null =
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
        context={switchCtx}
        expanded={ctx.isExpanded(entry.id)}
        onToggleExpand={(id) => ctx.toggleExpanded(id)}
      />
    );
  }

  const isCompaction = entry.itemType === "compaction";
  const markerLabel = isCompaction ? t("timeline.compactionTitle") : entry.itemType;
  return (
    <View class="flex-row items-center gap-3 py-2">
      <View class="h-px flex-1 bg-border" />
      <View class="flex-row items-center gap-1.5">
        {isCompaction ? <Icon name="scissors" size="xs" tone="muted-foreground" /> : null}
        <Text class="text-[13px] text-muted-foreground">{markerLabel}</Text>
      </View>
      <View class="h-px flex-1 bg-border" />
    </View>
  );
}
