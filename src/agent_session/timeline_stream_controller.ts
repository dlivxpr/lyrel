import { batch, computed, signal, type ListRef } from "nsh";
import { t } from "nsh/i18n";
import type {
  HostApi,
  PaneFindResultDto,
  TimelineBatchDto,
  TimelineItemDto,
} from "lyrel-native";
import { TextView } from "../ui";
import type { TimelineDisplayEntry } from "../timeline/activity_aggregator";
import { computeAnchorAfterPrepend } from "../timeline/scroll_anchor";

export interface TimelineStreamControllerOptions {
  getAgentId: () => string;
  getInitialProvider: () => string | undefined;
  getApi: () => HostApi | null;
  isDisposed: () => boolean;
  setStatusBanner: (msg: string | null) => void;
  onHydrateTracksFromTimeline: (rows: readonly TimelineItemDto[]) => void;
  onRefreshPermissions: () => Promise<void>;
}

/**
 * Owns timeline items, streaming batch application, optimistic user message
 * reconciliation, backward `wholeTurns` pagination, forward gap resync,
 * and `pane-find` orchestration for a single `AgentSessionPane`.
 */
export function createTimelineStreamController(opts: TimelineStreamControllerOptions) {
  const items = signal<TimelineItemDto[]>([]);
  const isRunning = signal(false);
  const activeTurnId = signal<string | null>(null);
  const hasOlder = signal(false);
  const loadingOlder = signal(false);
  const gapResyncing = signal(false);
  const epoch = signal<string | null>(null);
  const startSeq = signal<number | null>(null);
  const inputTokens = signal<number | null>(null);
  const outputTokens = signal<number | null>(null);
  const contextMaxTokens = signal<number | null>(null);
  const pendingOptimisticMessages = signal<TimelineItemDto[]>([]);

  const findOpen = signal(false);
  const findQuery = signal("");
  const findResult = signal<PaneFindResultDto | null>(null);

  let optimisticSeq = 0;
  let listRef: ListRef | null = null;
  let currentDisplayEntries: readonly TimelineDisplayEntry[] = [];
  let resyncInFlight = false;

  const isOptimisticReconciled = (
    opt: TimelineItemDto,
    canonical: readonly TimelineItemDto[],
  ): boolean => {
    const optCid =
      (opt.item && typeof opt.item === "object"
        ? (opt.item as Record<string, unknown>).clientMessageId
        : undefined) ?? null;
    if (typeof optCid !== "string" || !optCid) return false;
    return canonical.some((row) => {
      if (row.itemType !== "user_message") return false;
      const itemObj =
        row.item && typeof row.item === "object"
          ? (row.item as Record<string, unknown>)
          : null;
      return (
        itemObj?.clientMessageId === optCid ||
        (row as { clientMessageId?: string }).clientMessageId === optCid ||
        row.id === optCid
      );
    });
  };

  const renderedTimelineItems = computed<TimelineItemDto[]>(() => {
    const canonical = items();
    const pending = pendingOptimisticMessages();
    if (pending.length === 0) return canonical;
    const unreconciled = pending.filter((o) => !isOptimisticReconciled(o, canonical));
    return unreconciled.length === 0 ? canonical : [...canonical, ...unreconciled];
  });

  const sentMessages = (): string[] => {
    const rows = items();
    const out: string[] = [];
    for (let i = rows.length - 1; i >= 0; i--) {
      const row = rows[i];
      if (row.itemType !== "user_message" || !row.item || typeof row.item !== "object") continue;
      const text = (row.item as Record<string, unknown>).text;
      if (typeof text === "string" && text.trim().length > 0) {
        out.push(text.trim());
      }
    }
    return out;
  };

  const syncPlainTextOverrides = (api: HostApi, rows: readonly TimelineItemDto[]): void => {
    const agentId = opts.getAgentId();
    for (const row of rows) {
      if (row.itemType === "assistant_message" && row.item && typeof row.item === "object") {
        const md = (row.item as Record<string, unknown>).text;
        if (typeof md === "string" && md.length > 0) {
          try {
            const plain = TextView.plainText(TextView.parse(md));
            api.setPaneFindPlainText(agentId, row.id, plain);
          } catch {
            // Fallback to Rust raw text extraction if parse fails.
          }
        }
      }
    }
  };

  const scrollToFindItem = (itemId: string | null | undefined): void => {
    if (!itemId || !listRef) return;
    let targetIndex = -1;
    for (let i = 0; i < currentDisplayEntries.length; i++) {
      const entry = currentDisplayEntries[i];
      if (entry.id === itemId) {
        targetIndex = i;
        break;
      }
      if (entry.kind === "tool_group" && entry.items.some((tItem) => tItem.id === itemId)) {
        targetIndex = i;
        break;
      }
    }
    if (targetIndex >= 0) {
      listRef.scrollToIndex({
        index: targetIndex,
        viewPosition: 0.5,
        animated: false,
      });
    }
  };

  const runPaneFind = async (query: string, requestedIndex?: number | null): Promise<void> => {
    const api = opts.getApi();
    if (!api || opts.isDisposed()) return;
    const trimmed = query.trim();
    if (!trimmed) {
      findResult.set(null);
      return;
    }
    syncPlainTextOverrides(api, items());
    const result = await api.findInPane(opts.getAgentId(), trimmed, requestedIndex ?? 0);
    if (opts.isDisposed() || findQuery().trim() !== trimmed) return;
    findResult.set(result);
    scrollToFindItem(result.activeItemId);
  };

  const applyBatch = (tb: TimelineBatchDto): void => {
    batch(() => {
      items.set(tb.items);
      isRunning.set(tb.isRunning);
      activeTurnId.set(tb.activeTurnId ?? null);
      hasOlder.set(tb.hasOlder);
      epoch.set(tb.epoch ?? null);
      startSeq.set(tb.startSeq ?? null);
      if (tb.inputTokens !== undefined && tb.inputTokens !== null) {
        inputTokens.set(tb.inputTokens);
      }
      if (tb.outputTokens !== undefined && tb.outputTokens !== null) {
        outputTokens.set(tb.outputTokens);
      }
      const pending = pendingOptimisticMessages();
      if (pending.length > 0) {
        const remaining = pending.filter((o) => !isOptimisticReconciled(o, tb.items));
        if (remaining.length !== pending.length) {
          pendingOptimisticMessages.set(remaining);
        }
      }
    });
    opts.onHydrateTracksFromTimeline(tb.items);
    if (tb.needsResync && !resyncInFlight) {
      void runGapResync();
    }
    if (findOpen() && findQuery().trim().length > 0) {
      void runPaneFind(findQuery(), findResult()?.activeIndex ?? 0);
    }
  };

  const fetchAndApply = async (
    mode: "replace" | "prepend" | "resync",
    options: Record<string, unknown>,
  ): Promise<TimelineBatchDto | null> => {
    const api = opts.getApi();
    if (!api || opts.isDisposed()) return null;
    const agentId = opts.getAgentId();
    const resp = await api.fetchTimeline(agentId, options);
    const tb = api.applyTimelinePage(agentId, resp, mode);
    applyBatch(tb);
    return tb;
  };

  const runGapResync = async (): Promise<void> => {
    const api = opts.getApi();
    if (resyncInFlight || !api || opts.isDisposed()) return;
    resyncInFlight = true;
    gapResyncing.set(true);
    try {
      const anchor = await listRef?.measureScrollPosition().catch(() => null);
      await fetchAndApply("resync", {
        direction: "tail",
        wholeTurns: true,
        limit: 40,
      });
      await opts.onRefreshPermissions();
      if (anchor && listRef) {
        listRef.scrollToIndex({
          index: anchor.index,
          viewOffset: anchor.offset,
          animated: false,
        });
      }
      opts.setStatusBanner(t("timeline.resyncComplete"));
    } catch {
      // Keep banner concise; reconnect will retry.
    } finally {
      resyncInFlight = false;
      gapResyncing.set(false);
    }
  };

  const loadOlderTurns = async (): Promise<void> => {
    const api = opts.getApi();
    if (loadingOlder() || !hasOlder() || !api || opts.isDisposed()) return;
    const seq = startSeq();
    const ep = epoch();
    if (seq === null || !ep) return;

    loadingOlder.set(true);
    try {
      const anchor = await listRef?.measureScrollPosition().catch(() => null);
      const tb = await fetchAndApply("prepend", {
        direction: "before",
        wholeTurns: true,
        limit: 20,
        cursor: { epoch: ep, seq },
      });
      if (tb && tb.prependedCount > 0 && anchor && listRef) {
        const adjusted = computeAnchorAfterPrepend(
          anchor.index,
          anchor.offset,
          tb.prependedCount,
        );
        listRef.scrollToIndex({
          index: adjusted.index,
          viewOffset: adjusted.viewOffset,
          animated: false,
        });
      }
    } finally {
      loadingOlder.set(false);
    }
  };

  const insertOptimisticUserMessage = (
    text: string,
    clientMessageId: string,
    provider: string | undefined,
  ): (() => void) => {
    const optimisticId = `optimistic:${clientMessageId}`;
    optimisticSeq += 1;
    const optItem: TimelineItemDto = {
      id: optimisticId,
      seqStart: 900_000_000 + optimisticSeq,
      seqEnd: 900_000_000 + optimisticSeq,
      provider: provider ?? opts.getInitialProvider() ?? "",
      itemType: "user_message",
      item: {
        type: "user_message",
        text,
        clientMessageId,
        optimistic: true,
      },
      turnId: undefined,
      turnTrigger: true,
      timestamp: new Date().toISOString(),
      streaming: false,
    };
    pendingOptimisticMessages.update((prev) => [
      ...prev.filter((row) => row.id !== optimisticId),
      optItem,
    ]);
    listRef?.scrollToEnd({ animated: false });
    queueMicrotask(() => {
      if (!opts.isDisposed()) listRef?.scrollToEnd({ animated: false });
    });
    return () => {
      pendingOptimisticMessages.update((prev) =>
        prev.filter((row) => row.id !== optimisticId),
      );
    };
  };

  const scrollToEnd = (): void => {
    listRef?.scrollToEnd({ animated: false });
  };

  const applyUsageMetrics = (usage: {
    inputTokens?: number | null;
    outputTokens?: number | null;
    contextWindowMaxTokens?: number | null;
  }): void => {
    if (typeof usage.inputTokens === "number") inputTokens.set(usage.inputTokens);
    if (typeof usage.outputTokens === "number") outputTokens.set(usage.outputTokens);
    if (typeof usage.contextWindowMaxTokens === "number") {
      contextMaxTokens.set(usage.contextWindowMaxTokens);
    }
  };

  return {
    items,
    renderedTimelineItems,
    isRunning,
    activeTurnId,
    hasOlder,
    loadingOlder,
    gapResyncing,
    epoch,
    startSeq,
    inputTokens,
    outputTokens,
    contextMaxTokens,
    findOpen,
    findQuery,
    findResult,
    setListRef: (r: ListRef) => {
      listRef = r;
    },
    setDisplayEntries: (entries: readonly TimelineDisplayEntry[]) => {
      currentDisplayEntries = entries;
    },
    sentMessages,
    applyBatch,
    fetchAndApply,
    runGapResync,
    loadOlderTurns,
    runPaneFind,
    insertOptimisticUserMessage,
    scrollToEnd,
    applyUsageMetrics,
  };
}
