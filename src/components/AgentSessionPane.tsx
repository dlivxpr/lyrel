import { batch, cleanup, computed, effect, platform, signal, Text, View, type JSX, type ListRef } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostApi,
  type PaneFindResultDto,
  type ScheduleRecordDto,
  type TimelineBatchDto,
  type TimelineItemDto,
} from "lyrel-native";
import { COMMAND_IDS, commandBus, GLOBAL_NON_OVERLAY_WHEN } from "../actions";
import { defaultSendBehavior, pushMobileSheetTab } from "../store";
import { createHostApiVoiceAdapter, voiceSessionStore } from "../voice";
import { resolveProviderLabel } from "../composer/draft_options";
import {
  extractRetractedSteerTexts,
  filterVisibleSubagents,
  mergeSubagents,
  parseChildAgentsForParent,
  parseHeartbeatListResponse,
  parseQueueListResponse,
  parseQueueSyncResponse,
  parseSubagentListResponse,
  parseTaskItemsArray,
  parseTasksFromAgentRecord,
  parseTasksFromTimelineItems,
  RichComposer,
  type DraftOptionSelection,
  type HeartbeatDraftInput,
  type HeartbeatDto,
  type QueueItemDto,
  type RichComposerHandle,
  type SubagentTrackItem,
  type TaskTrackItemDto,
} from "../composer";
import {
  listPluginPanels,
  PluginPanelHost,
  resolvePluginTitle,
  translatePlugin,
  type PluginPanelContribution,
} from "../plugins";
import {
  AlertDialog,
  Badge,
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  StatusPill,
  Surface,
  TextView,
  type RichEditorRef,
} from "../ui";
import { AgentTimeline } from "./AgentTimeline";
import {
  ArchivedAgentCallout,
  recordArchivedAgent,
  removeArchivedAgentRecord,
} from "./ArchivedAgents";
import { PaneFindBar } from "./PaneFindBar";
import { ParentAgentCallout, ParentAgentPill } from "./ParentAgent";
import {
  PermissionApprovalCard,
  QuestionStepCard,
  type PermissionRequestDto,
  type QuestionAnswerDto,
} from "./TimelineCards";
import {
  buildForkPayload,
  computeAnchorAfterPrepend,
  isRewindUnknownError,
  type ParsedTimelineLink,
  type TimelineDisplayEntry,
  type TurnSummary,
} from "./timeline_utils";

export interface ForkResultEvent {
  readonly target: "tab" | "workspace";
  readonly payloadSent: Record<string, unknown>;
  readonly forkedAgentId?: string;
  readonly title?: string;
}

export interface AgentSessionPaneProps {
  /** Owning host ID. */
  hostId: string;
  /** Target agent session ID. */
  agentId: string;
  /** Optional owning workspace ID (used to key Composer drafts). */
  workspaceId?: string;
  /** Optional workspace root directory (used for `@` file mentions and provider snapshots). */
  cwd?: string;
  /** Optional initial provider hint (e.g. `"mock"`). */
  initialProvider?: string;
  /** Optional initial model ID hint (e.g. `"k3.2-flash"`). */
  initialModel?: string;
  /** Optional initial thinking option ID hint (e.g. `"max"` / `"high"`). */
  initialThinking?: string;
  /** Optional display title for the session header. */
  title?: string | null;
  /** Hide the standalone session header bar when embedded inside `WorkspaceScreen`'s tab bar. */
  hideHeader?: boolean;
  /** True when rendering a read-only provider subagent pane (disables Fork & Rewind). */
  readOnly?: boolean;
  /** Optional reduced-motion override for tests/previews. */
  reducedMotion?: boolean;
  /** Optional callback invoked when a workspace link is intercepted. */
  onWorkspaceLinkJump?: (link: Extract<ParsedTimelineLink, { kind: "workspace_file" }>) => void;
  /** Optional callback invoked after Fork succeeds ("tab" or "workspace"). */
  onForkAgent?: (event: ForkResultEvent) => void;
  /** Desktop handler invoked when user opens a visible subagent from **Subagents track**. */
  onOpenSubagentDesktop?: (item: SubagentTrackItem) => void;
  /** Optional mobile handler overriding default `pushMobileSheetTab(...)`. */
  onOpenSubagentMobile?: (item: SubagentTrackItem) => void;
  /** Optional explicit `supportsSteer` capability override for tests. */
  supportsSteerOverride?: boolean;
  /** Optional ref hook for Composer `RichEditor` (useful in E2E tests). */
  editorRef?: (ref: RichEditorRef) => void;
  /** Optional imperative handle hook for `RichComposer` (useful in E2E tests). */
  composerHandle?: (handle: RichComposerHandle) => void;
  /** Optional desktop keyboard override for testing mobile behavior. */
  forceDesktopComposer?: boolean;
  /** Optional workspace diff stat summary (`+X -Y`) for the above-composer diff pill. */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Optional handler invoked by `/exit` (`/quit`, `/q`) to archive the current agent. */
  onArchiveAgent?: () => Promise<void>;
  /** Optional handler invoked by `/clear` (`/new`) to archive this agent and open a fresh draft tab. */
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  /** Optional handler to jump back to parent agent from a child agent pill. */
  onOpenParentAgent?: (parentAgentId: string) => void;
  /** Optional handler invoked to open an agent-context plugin panel inside `WorkspaceScreen`. */
  onOpenPluginPanel?: (panel: PluginPanelContribution, agentId: string) => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Live streaming Agent session panel wiring:
 * - Single-write-owner Rust `TimelineReducer` via `HostApi.subscribeTimelineReduced` (`16–32ms` coalescing)
 * - Initial `wholeTurns` tail fetch + `onLoadMoreAtStart` backward pagination with anchor preservation
 * - Automatic forward `seq` gap resync & reconnect subscription restoration
 * - Real-time ordered Permission Approval cards (never auto-approves multi-allow)
 * - Multi-step `question` cards (distinguishing Skip step vs Cancel all `cancelled: true`)
 * - Completed turn footer (Copy, duration, context window, Usage report HoverCard/Sheet, Rewind, Fork)
 * - Button-only `AlertDialog` Rewind confirmation + `unknown` outcome recovery guidance
 * - `mod+f` `pane-find` backed by `lyrel-native` UTF-16 match indexing
 */
export function AgentSessionPane(props: AgentSessionPaneProps): JSX.Element {
  const initialHost = HostRuntime.listHosts().find((h) => h.hostId === props.hostId);
  const items = signal<TimelineItemDto[]>([]);
  const isRunning = signal(false);
  const activeTurnId = signal<string | null>(null);
  const hasOlder = signal(false);
  const loadingOlder = signal(false);
  const gapResyncing = signal(false);
  const connected = signal(initialHost?.state === "connected");
  const statusBanner = signal<string | null>(null);
  const epoch = signal<string | null>(null);
  const startSeq = signal<number | null>(null);
  const inputTokens = signal<number | null>(null);
  const outputTokens = signal<number | null>(null);
  const contextMaxTokens = signal<number | null>(null);
  const hydratedProvider = signal<string | undefined>(props.initialProvider);
  const hydratedModel = signal<string | null | undefined>(props.initialModel);
  const hydratedMode = signal<string | null | undefined>(undefined);
  const hydratedThinking = signal<string | null | undefined>(props.initialThinking);
  const hydratedOptions = signal<Record<string, unknown> | undefined>(undefined);
  const hydrationRevision = signal(0);
  const composerError = signal<string | null>(null);
  const stagedSwitch = signal<DraftOptionSelection | null>(null);
  const archivedAt = signal<string | null>(null);
  const parentAgentId = signal<string | null>(null);
  const parentAgentTitle = signal<string | null>(null);
  const parentAgentRunning = signal(false);
  const pendingOptimisticMessages = signal<TimelineItemDto[]>([]);
  let optimisticSeq = 0;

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
    const opts = pendingOptimisticMessages();
    if (opts.length === 0) return canonical;
    const unreconciled = opts.filter((o) => !isOptimisticReconciled(o, canonical));
    return unreconciled.length === 0 ? canonical : [...canonical, ...unreconciled];
  });
  let useScheduleBackedHeartbeats = false;
  let scheduleBackedHeartbeatIds = new Set<string>();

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

  const scheduleToHeartbeatDto = (s: ScheduleRecordDto): HeartbeatDto => ({
    id: s.id,
    agentId: s.targetAgentId ?? props.agentId,
    label: s.name?.trim() || t("composerTracks.heartbeatDefaultLabel"),
    cron: s.cronExpression ?? "",
    prompt: s.prompt,
    enabled: s.status === "active",
    lastTriggeredAt: s.lastRunAt ?? null,
    triggerCount: s.runCount ?? 0,
  });

  const isUnsupportedMethodError = (err: unknown): boolean => {
    const msg = String(err).toLowerCase();
    return (
      msg.includes("unknown") ||
      msg.includes("unsupported") ||
      msg.includes("not found") ||
      msg.includes("not implemented") ||
      msg.includes("unrecognized") ||
      msg.includes("invalid_request")
    );
  };

  // Pending permission / question cards pinned outside recycled List rows.
  const pendingPermissions = signal<PermissionRequestDto[]>([]);
  const permissionBusy = signal(false);

  // Composer Tracks & Heartbeat state (Slice 1 Ticket 11).
  const queueItems = signal<QueueItemDto[]>([]);
  const queueHeld = signal(false);
  const subagents = signal<SubagentTrackItem[]>([]);
  const tasks = signal<TaskTrackItemDto[]>([]);
  const heartbeats = signal<HeartbeatDto[]>([]);
  const retractedSteerTexts = signal<string[]>([]);

  // Rewind `unknown` post-restart recovery banner state.
  const rewindUnknownDetail = signal<string | null>(null);

  // `pane-find` state backed by `lyrel-native`.
  const findOpen = signal(false);
  const findQuery = signal("");
  const findResult = signal<PaneFindResultDto | null>(null);
  const lastForkNotice = signal<string | null>(null);
  const inlineAgentPluginPanel = signal<{ pluginId: string; panelId: string } | null>(null);

  let listRef: ListRef | null = null;
  let composerHandleRef: import("../composer").RichComposerHandle | null = null;
  let activeApi: HostApi | null = null;
  const apiReady = signal(false);
  let currentDisplayEntries: readonly TimelineDisplayEntry[] = [];
  let resyncInFlight = false;
  let disposed = false;
  let heartbeatSeq = 0;

  const syncPlainTextOverrides = (api: HostApi, rows: readonly TimelineItemDto[]): void => {
    for (const row of rows) {
      if (row.itemType === "assistant_message" && row.item && typeof row.item === "object") {
        const md = (row.item as Record<string, unknown>).text;
        if (typeof md === "string" && md.length > 0) {
          try {
            const plain = TextView.plainText(TextView.parse(md));
            api.setPaneFindPlainText(props.agentId, row.id, plain);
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
    if (!activeApi || disposed) return;
    const trimmed = query.trim();
    if (!trimmed) {
      findResult.set(null);
      return;
    }
    syncPlainTextOverrides(activeApi, items());
    const result = await activeApi.findInPane(props.agentId, trimmed, requestedIndex ?? 0);
    if (disposed || findQuery().trim() !== trimmed) return;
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
      const opts = pendingOptimisticMessages();
      if (opts.length > 0) {
        const remaining = opts.filter((o) => !isOptimisticReconciled(o, tb.items));
        if (remaining.length !== opts.length) {
          pendingOptimisticMessages.set(remaining);
        }
      }
    });
    if (tasks().length === 0) {
      hydrateTracksFromTimeline(tb.items);
    }
    if (tb.needsResync && !resyncInFlight) {
      void runGapResync();
    }
    if (findOpen() && findQuery().trim().length > 0) {
      void runPaneFind(findQuery(), findResult()?.activeIndex ?? 0);
    }
  };

  type HydratedAgentRecordShape = {
    id?: string;
    title?: string | null;
    provider?: string;
    model?: string | null;
    mode?: string | null;
    thinking?: string | null;
    thinkingOptionId?: string | null;
    currentModeId?: string | null;
    providerOptions?: Record<string, unknown> | null;
    archivedAt?: string | null;
    parentAgentId?: string | null;
    runtimeInfo?: {
      model?: string | null;
      modeId?: string | null;
      thinkingOptionId?: string | null;
    } | null;
    lastUsage?: {
      inputTokens?: number | null;
      outputTokens?: number | null;
      contextWindowUsedTokens?: number | null;
      contextWindowMaxTokens?: number | null;
      totalCostUsd?: number | null;
    } | null;
  };

  const applyAgentRecordHydration = (rec: HydratedAgentRecordShape): void => {
    batch(() => {
      if (typeof rec.provider === "string" && rec.provider) {
        hydratedProvider.set(rec.provider);
      }
      if (rec.runtimeInfo?.model !== undefined || "model" in rec) {
        const modelVal = rec.runtimeInfo?.model !== undefined ? rec.runtimeInfo.model : rec.model;
        hydratedModel.set(typeof modelVal === "string" && modelVal ? modelVal : null);
      }
      if (
        rec.runtimeInfo?.modeId !== undefined ||
        "currentModeId" in rec ||
        "mode" in rec
      ) {
        const modeVal =
          rec.runtimeInfo?.modeId !== undefined
            ? rec.runtimeInfo.modeId
            : rec.currentModeId !== undefined
              ? rec.currentModeId
              : rec.mode;
        hydratedMode.set(typeof modeVal === "string" && modeVal ? modeVal : null);
      }
      if (
        rec.runtimeInfo?.thinkingOptionId !== undefined ||
        "thinkingOptionId" in rec ||
        "thinking" in rec
      ) {
        const thinkingVal =
          rec.runtimeInfo?.thinkingOptionId !== undefined
            ? rec.runtimeInfo.thinkingOptionId
            : rec.thinkingOptionId !== undefined
              ? rec.thinkingOptionId
              : rec.thinking;
        hydratedThinking.set(
          typeof thinkingVal === "string" && thinkingVal ? thinkingVal : null,
        );
      }
      if (rec.providerOptions && typeof rec.providerOptions === "object") {
        hydratedOptions.set({ ...rec.providerOptions });
      } else if ("providerOptions" in rec) {
        hydratedOptions.set({});
      }
      if (!stagedSwitch()) {
        hydrationRevision.update((v) => v + 1);
      }
    });
  };

  const fetchPendingPermissions = async (): Promise<void> => {
    if (!activeApi || disposed) return;
    try {
      const resp = (await activeApi.rawRpc(
        { type: "fetch_agent_request", agentId: props.agentId },
        true,
        5_000,
      )) as {
        payload?: {
          pendingPermissions?: PermissionRequestDto[];
          agent?: HydratedAgentRecordShape;
        };
      };
      if (!disposed) {
        if (Array.isArray(resp?.payload?.pendingPermissions)) {
          pendingPermissions.set(resp.payload.pendingPermissions);
        }
        const rec = resp?.payload?.agent;
        if (rec) {
          archivedAt.set(typeof rec.archivedAt === "string" && rec.archivedAt ? rec.archivedAt : null);
          const pid =
            typeof rec.parentAgentId === "string" && rec.parentAgentId.trim()
              ? rec.parentAgentId.trim()
              : null;
          parentAgentId.set(pid);
          if (pid && activeApi) {
            void activeApi
              .rawRpc({ type: "fetch_agent_request", agentId: pid }, true, 3_000)
              .then((parentResp) => {
                if (disposed) return;
                const pAgent = (parentResp as {
                  payload?: { agent?: { title?: string | null; status?: string } };
                })?.payload?.agent;
                if (pAgent) {
                  parentAgentTitle.set(pAgent.title ?? null);
                  parentAgentRunning.set(pAgent.status === "running");
                }
              })
              .catch(() => {
                // Optional parent lookup.
              });
          }
          applyAgentRecordHydration(rec);
          const usage = rec.lastUsage;
          if (usage) {
            if (typeof usage.inputTokens === "number") inputTokens.set(usage.inputTokens);
            if (typeof usage.outputTokens === "number") outputTokens.set(usage.outputTokens);
            if (typeof usage.contextWindowMaxTokens === "number") {
              contextMaxTokens.set(usage.contextWindowMaxTokens);
            }
          }
        }
        const agentTasks = parseTasksFromAgentRecord(resp);
        if (agentTasks.length > 0) {
          tasks.set(agentTasks);
        }
      }
    } catch {
      // Ignore transient permission hydrate failures.
    }
  };

  const refreshQueue = async (): Promise<void> => {
    if (!activeApi || disposed) return;
    try {
      const resp = await activeApi.queueOperation(props.agentId, "list", {});
      if (disposed) return;
      const parsed = parseQueueListResponse(resp);
      batch(() => {
        queueItems.set(parsed.items);
        queueHeld.set(parsed.held);
      });
    } catch {
      try {
        const syncResp = await activeApi.queueOperation(props.agentId, "sync", {});
        if (disposed) return;
        const parsed = parseQueueSyncResponse(syncResp, props.agentId);
        batch(() => {
          queueItems.set(parsed.items);
          queueHeld.set(parsed.held);
        });
      } catch {
        // Ignore transient queue hydrate failures.
      }
    }
  };

  const refreshSubagents = async (): Promise<void> => {
    if (!activeApi || disposed) return;
    try {
      const [sessionsResp, agentsResp] = await Promise.all([
        activeApi.listSubagents(props.agentId).catch(() => null),
        activeApi.listAgents(true, false).catch(() => null),
      ]);
      if (disposed) return;
      const childSessions = sessionsResp ? parseSubagentListResponse(sessionsResp) : [];
      const childAgents = agentsResp
        ? parseChildAgentsForParent(agentsResp, props.agentId)
        : [];
      subagents.set(filterVisibleSubagents(mergeSubagents(childSessions, childAgents)));
    } catch {
      // Ignore transient subagent hydrate failures.
    }
  };

  const refreshHeartbeats = async (): Promise<void> => {
    if (!activeApi || disposed) return;
    const seq = ++heartbeatSeq;
    const loadScheduleHeartbeats = async (): Promise<HeartbeatDto[]> => {
      const list = await activeApi!.listSchedules();
      return list.schedules
        .filter(
          (s) =>
            s.targetKind === "existing_agent" &&
            s.targetAgentId === props.agentId &&
            s.status !== "completed",
        )
        .map(scheduleToHeartbeatDto);
    };

    let nativeItems: HeartbeatDto[] = [];
    if (!useScheduleBackedHeartbeats) {
      try {
        const resp = await activeApi.manageHeartbeat(props.agentId, "list", {});
        nativeItems = parseHeartbeatListResponse(resp);
      } catch (err) {
        if (isUnsupportedMethodError(err)) {
          useScheduleBackedHeartbeats = true;
        }
      }
    }

    let scheduleItems: HeartbeatDto[] = [];
    try {
      scheduleItems = await loadScheduleHeartbeats();
    } catch {
      // Ignore if schedules are unavailable or viewer lacks AutomationManage permission.
    }

    if (disposed || seq !== heartbeatSeq) return;
    const nextScheduleIds = new Set<string>();
    const merged: HeartbeatDto[] = [...nativeItems];
    const seen = new Set(nativeItems.map((hb) => hb.id));
    for (const item of scheduleItems) {
      nextScheduleIds.add(item.id);
      if (!seen.has(item.id)) {
        seen.add(item.id);
        merged.push(item);
      }
    }
    scheduleBackedHeartbeatIds = nextScheduleIds;
    heartbeats.set(merged);
  };

  const hydrateTracksFromTimeline = (rows: readonly TimelineItemDto[]): void => {
    const fromTodo = parseTasksFromTimelineItems(rows);
    if (fromTodo.length > 0) {
      tasks.set(fromTodo);
    }
  };

  const fetchAndApply = async (
    mode: "replace" | "prepend" | "resync",
    options: Record<string, unknown>,
  ): Promise<TimelineBatchDto | null> => {
    if (!activeApi || disposed) return null;
    const resp = await activeApi.fetchTimeline(props.agentId, options);
    const batch = activeApi.applyTimelinePage(props.agentId, resp, mode);
    applyBatch(batch);
    return batch;
  };

  const runGapResync = async (): Promise<void> => {
    if (resyncInFlight || !activeApi || disposed) return;
    resyncInFlight = true;
    gapResyncing.set(true);
    try {
      const anchor = await listRef?.measureScrollPosition().catch(() => null);
      await fetchAndApply("resync", {
        direction: "tail",
        wholeTurns: true,
        limit: 40,
      });
      await fetchPendingPermissions();
      if (anchor && listRef) {
        listRef.scrollToIndex({
          index: anchor.index,
          viewOffset: anchor.offset,
          animated: false,
        });
      }
      statusBanner.set(t("timeline.resyncComplete"));
    } catch {
      // Keep banner concise; reconnect will retry.
    } finally {
      resyncInFlight = false;
      gapResyncing.set(false);
    }
  };

  const loadOlderTurns = async (): Promise<void> => {
    if (loadingOlder() || !hasOlder() || !activeApi || disposed) return;
    const seq = startSeq();
    const ep = epoch();
    if (seq === null || !ep) return;

    loadingOlder.set(true);
    try {
      const anchor = await listRef?.measureScrollPosition().catch(() => null);
      const batch = await fetchAndApply("prepend", {
        direction: "before",
        wholeTurns: true,
        limit: 20,
        cursor: { epoch: ep, seq },
      });
      if (batch && batch.prependedCount > 0 && anchor && listRef) {
        const adjusted = computeAnchorAfterPrepend(
          anchor.index,
          anchor.offset,
          batch.prependedCount,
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

  const handlePermissionOption = async (permissionId: string, optionId: string): Promise<void> => {
    if (!activeApi || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      const req = pendingPermissions().find((p) => p.permissionId === permissionId);
      const opt = req?.options.find((o) => o.optionId === optionId);
      const kindLower = (opt?.kind ?? "").toLowerCase();
      const idLower = optionId.toLowerCase();
      const isDeny =
        kindLower.startsWith("reject") ||
        kindLower.startsWith("deny") ||
        idLower.startsWith("reject") ||
        idLower.startsWith("deny") ||
        idLower === "cancel";
      await activeApi.replyPermission(props.agentId, permissionId, {
        optionId,
        selectedActionId: optionId,
        behavior: isDeny ? "deny" : "allow",
        cancelled: isDeny,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
      statusBanner.set(t("timelineDeep.permissionResolved"));
    } catch (err) {
      statusBanner.set(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handlePermissionCancel = async (permissionId: string): Promise<void> => {
    if (!activeApi || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await activeApi.replyPermission(props.agentId, permissionId, {
        cancelled: true,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
    } catch (err) {
      statusBanner.set(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handleQuestionSubmit = async (
    permissionId: string,
    answers: QuestionAnswerDto[],
  ): Promise<void> => {
    if (!activeApi || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await activeApi.replyQuestion(props.agentId, permissionId, {
        cancelled: false,
        answers,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
      statusBanner.set(t("timelineDeep.permissionResolved"));
    } catch (err) {
      statusBanner.set(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handleQuestionCancelAll = async (permissionId: string): Promise<void> => {
    if (!activeApi || permissionBusy()) return;
    permissionBusy.set(true);
    try {
      await activeApi.replyQuestion(props.agentId, permissionId, {
        cancelled: true,
      });
      pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== permissionId));
    } catch (err) {
      statusBanner.set(String(err));
    } finally {
      permissionBusy.set(false);
    }
  };

  const handleRequestRewind = async (summary: TurnSummary): Promise<void> => {
    if (props.readOnly || !activeApi) return;
    // Button-only AlertDialog (NEVER `input`, unsupported on Windows/Linux/GPUI).
    const choice = await AlertDialog.show({
      title: t("timelineDeep.rewindConfirmTitle"),
      description: t("timelineDeep.rewindConfirmBody", {
        turn: summary.turnId,
        range: `${summary.startSeq}–${summary.endSeq}`,
      }),
      actions: [
        { id: "cancel", label: t("timelineDeep.rewindConfirmCancel"), role: "cancel" },
        {
          id: "rewind",
          label: t("timelineDeep.rewindConfirmButton"),
          role: "destructive",
        },
      ],
    });
    if (choice.action !== "rewind" || disposed || !activeApi) return;

    try {
      await activeApi.rewindAgent(props.agentId, {
        retireFromSeq: summary.startSeq,
        scope: "conversation",
      });
      rewindUnknownDetail.set(null);
      await runGapResync();
    } catch (err) {
      const msg = String(err);
      if (isRewindUnknownError(msg)) {
        rewindUnknownDetail.set(msg);
      } else {
        statusBanner.set(t("timelineDeep.rewindFailed", { error: msg }));
      }
    }
  };

  const handleUserRewind = async (input: {
    seq: number;
    text: string;
    scope: "conversation" | "files" | "both";
  }): Promise<void> => {
    if (props.readOnly || !activeApi) return;
    try {
      await activeApi.rewindAgent(props.agentId, {
        retireFromSeq: input.seq,
        scope: input.scope,
      });
      rewindUnknownDetail.set(null);
      await runGapResync();
      if (input.text) {
        composerHandleRef?.setText(input.text);
      }
    } catch (err) {
      const msg = String(err);
      if (isRewindUnknownError(msg)) {
        rewindUnknownDetail.set(msg);
      } else {
        statusBanner.set(t("timelineDeep.rewindFailed", { error: msg }));
      }
    }
  };

  const handleFork = async (summary: TurnSummary, target: "tab" | "workspace"): Promise<void> => {
    if (props.readOnly || !activeApi) return;
    const baseTitle = props.title ?? props.agentId;
    const suffix = summary.completed ? "Fork" : "Live Fork";
    const forkPayload = buildForkPayload({
      completed: summary.completed,
      boundarySeq: summary.endSeq,
      boundaryEpoch: epoch(),
      title: `${baseTitle} (${suffix})`,
    });

    try {
      const resp = (await activeApi.forkAgent(props.agentId, forkPayload)) as {
        payload?: { agent?: { id?: string; title?: string } };
      };
      const forkedAgent = resp?.payload?.agent;
      const forkedTitle = forkedAgent?.title ?? `${baseTitle} (${suffix})`;
      lastForkNotice.set(
        target === "tab"
          ? t("timelineDeep.forkSucceededTab", { title: forkedTitle })
          : t("timelineDeep.forkSucceededWorkspace", { title: forkedTitle }),
      );
      props.onForkAgent?.({
        target,
        payloadSent: forkPayload,
        forkedAgentId: forkedAgent?.id,
        title: forkedTitle,
      });
    } catch (err) {
      statusBanner.set(t("timelineDeep.forkFailed", { error: String(err) }));
    }
  };

  const applyStagedProviderSwitchIfNeeded = async (): Promise<void> => {
    const sw = stagedSwitch();
    if (!sw || !activeApi) return;
    const activeTurnBehavior =
      isRunning() && defaultSendBehavior() === "interrupt" ? "interrupt" : "reject";
    try {
      const resp = (await activeApi.switchAgentProvider({
        agentId: props.agentId,
        provider: sw.provider,
        model: sw.model ?? null,
        modeId: sw.mode ?? null,
        thinkingOptionId: sw.thinking ?? null,
        providerOptionsJson:
          sw.options && Object.keys(sw.options).length > 0
            ? JSON.stringify(sw.options)
            : null,
        activeTurnBehavior,
        clearPendingPermissions: false,
      })) as { payload?: { agent?: HydratedAgentRecordShape } } | null;
      const switchedAgent = resp?.payload?.agent;
      batch(() => {
        stagedSwitch.set(null);
        composerError.set(null);
        if (switchedAgent) {
          applyAgentRecordHydration(switchedAgent);
        } else {
          hydratedProvider.set(sw.provider);
          hydratedModel.set(sw.model ?? null);
          hydratedMode.set(sw.mode ?? null);
          hydratedThinking.set(sw.thinking ?? null);
          hydratedOptions.set(sw.options ? { ...sw.options } : {});
          hydrationRevision.update((v) => v + 1);
        }
      });
    } catch (err) {
      const msg = String(err);
      if (!disposed) {
        composerError.set(msg);
        statusBanner.set(msg);
      }
      throw err;
    }
  };

  const handleSend = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
  ): Promise<unknown> => {
    if (props.readOnly) return null;
    if (!activeApi) {
      throw new Error(t("composer.disconnected"));
    }
    composerError.set(null);
    statusBanner.set(null);
    const optimisticId = `optimistic:${clientMessageId}`;
    const shouldInsertOptimistic = text.trim().length > 0;
    if (shouldInsertOptimistic) {
      optimisticSeq += 1;
      const optItem: TimelineItemDto = {
        id: optimisticId,
        seqStart: 900_000_000 + optimisticSeq,
        seqEnd: 900_000_000 + optimisticSeq,
        provider: hydratedProvider() ?? props.initialProvider ?? "",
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
      // Immediately scroll to bottom on submit (matching Paseo).
      listRef?.scrollToEnd({ animated: false });
      queueMicrotask(() => {
        if (!disposed) listRef?.scrollToEnd({ animated: false });
      });
    }
    const removeOptimistic = () => {
      if (!shouldInsertOptimistic) return;
      pendingOptimisticMessages.update((prev) =>
        prev.filter((row) => row.id !== optimisticId),
      );
    };
    try {
      await applyStagedProviderSwitchIfNeeded();
      const res = (await activeApi.sendPrompt(props.agentId, {
        text,
        clientMessageId,
        attachments,
      })) as { payload?: { status?: string } } | null;
      if (
        res?.payload?.status === "queued" ||
        res?.payload?.status === "out_of_band"
      ) {
        removeOptimistic();
      }
      await refreshQueue();
      listRef?.scrollToEnd({ animated: false });
      return res;
    } catch (err) {
      removeOptimistic();
      throw err;
    }
  };

  const handleSteer = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
  ): Promise<unknown> => {
    if (props.readOnly) return null;
    if (!activeApi) {
      throw new Error(t("composer.disconnected"));
    }
    await applyStagedProviderSwitchIfNeeded();
    const res = await activeApi.steerAgent(props.agentId, {
      text,
      clientMessageId,
      attachments,
    });
    await fetchPendingPermissions();
    await refreshQueue();
    return res;
  };

  const handleEditQueueItem = async (itemId: string, nextText: string): Promise<void> => {
    if (!activeApi) return;
    const resp = await activeApi.queueOperation(props.agentId, "edit", {
      itemId,
      text: nextText,
    });
    const parsed = parseQueueListResponse(resp);
    batch(() => {
      queueItems.set(parsed.items);
      queueHeld.set(parsed.held);
    });
  };

  const handleReorderQueueItem = async (
    itemId: string,
    direction: "up" | "down",
  ): Promise<void> => {
    if (!activeApi) return;
    const resp = await activeApi.queueOperation(props.agentId, "reorder", {
      itemId,
      direction,
    });
    const parsed = parseQueueListResponse(resp);
    batch(() => {
      queueItems.set(parsed.items);
      queueHeld.set(parsed.held);
    });
  };

  const handlePromoteQueueItem = async (itemId: string): Promise<void> => {
    if (!activeApi) return;
    await activeApi.queueOperation(props.agentId, "promote", { itemId });
    await refreshQueue();
  };

  const handleWithdrawQueueItem = async (itemId: string): Promise<void> => {
    if (!activeApi) return;
    await activeApi.queueOperation(props.agentId, "withdraw", { itemId });
    await refreshQueue();
  };

  const handleResumeQueue = async (): Promise<void> => {
    if (!activeApi) return;
    const resp = await activeApi.queueOperation(props.agentId, "resume", {});
    const parsed = parseQueueListResponse(resp);
    batch(() => {
      queueItems.set(parsed.items);
      queueHeld.set(parsed.held);
    });
  };

  const handleCreateHeartbeat = async (input: HeartbeatDraftInput): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    const createViaSchedule = async () => {
      const created = await activeApi!.createSchedule({
        name: input.label,
        prompt: input.prompt,
        cadenceKind: "cron",
        cronExpression: input.cron,
        targetKind: "existing_agent",
        targetAgentId: props.agentId,
      });
      if (!input.enabled && created.scheduleId) {
        await activeApi!.pauseSchedule(created.scheduleId);
      }
    };
    if (useScheduleBackedHeartbeats) {
      await createViaSchedule();
    } else {
      try {
        await activeApi.manageHeartbeat(props.agentId, "create", {
          label: input.label,
          cron: input.cron,
          prompt: input.prompt,
          enabled: input.enabled,
        });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await createViaSchedule();
      }
    }
    await refreshHeartbeats();
  };

  const handleUpdateHeartbeat = async (
    heartbeatId: string,
    patch: Partial<HeartbeatDraftInput>,
  ): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    const updateViaSchedule = async () => {
      await activeApi!.updateSchedule({
        scheduleId: heartbeatId,
        name: patch.label,
        prompt: patch.prompt,
        cadenceKind: patch.cron !== undefined ? "cron" : undefined,
        cronExpression: patch.cron,
      });
      if (patch.enabled === true) {
        await activeApi!.resumeSchedule(heartbeatId);
      } else if (patch.enabled === false) {
        await activeApi!.pauseSchedule(heartbeatId);
      }
    };
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await updateViaSchedule();
    } else {
      try {
        await activeApi.manageHeartbeat(props.agentId, "update", {
          heartbeatId,
          ...patch,
        });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await updateViaSchedule();
      }
    }
    await refreshHeartbeats();
  };

  const handleDeleteHeartbeat = async (heartbeatId: string): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await activeApi.deleteSchedule(heartbeatId);
    } else {
      try {
        await activeApi.manageHeartbeat(props.agentId, "delete", { heartbeatId });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await activeApi.deleteSchedule(heartbeatId);
      }
    }
    await refreshHeartbeats();
  };

  const handleTriggerHeartbeat = async (heartbeatId: string): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    const target = heartbeats().find((h) => h.id === heartbeatId);
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await activeApi.runScheduleOnce(heartbeatId);
    } else {
      try {
        await activeApi.manageHeartbeat(props.agentId, "trigger", { heartbeatId });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await activeApi.runScheduleOnce(heartbeatId);
      }
    }
    await refreshHeartbeats();
    if (target) {
      statusBanner.set(t("composerTracks.heartbeatTriggeredNotice", { label: target.label }));
    }
  };

  let mutationChain: Promise<void> = Promise.resolve();

  const handleOptionsChange = (next: DraftOptionSelection): void => {
    if (!activeApi || !connected()) return;
    composerError.set(null);
    const liveProvider = hydratedProvider() ?? props.initialProvider ?? "";
    if (!liveProvider) return;
    if (next.provider && next.provider !== liveProvider) {
      stagedSwitch.set({
        ...next,
        options: next.options ? { ...next.options } : {},
      });
      return;
    }
    if (stagedSwitch()) {
      stagedSwitch.set(null);
    }

    const hModel = hydratedModel() ?? null;
    const hMode = hydratedMode() ?? null;
    const hThinking = hydratedThinking() ?? null;
    const hOpts = hydratedOptions() ?? {};
    const nextModel = next.model ?? null;
    const nextMode = next.mode ?? null;
    const nextThinking = next.thinking ?? null;
    const nextOpts = next.options ?? {};

    const modelChanged = nextModel !== hModel;
    const modeChanged = nextMode !== null && nextMode !== hMode;
    const thinkingChanged = nextThinking !== hThinking;
    const optsPatch: Record<string, unknown> = {};
    let optsChanged = false;
    for (const [k, v] of Object.entries(nextOpts)) {
      if (JSON.stringify(hOpts[k]) !== JSON.stringify(v)) {
        optsPatch[k] = v;
        optsChanged = true;
      }
    }
    for (const k of Object.keys(hOpts)) {
      if (!(k in nextOpts)) {
        optsPatch[k] = null;
        optsChanged = true;
      }
    }

    if (!modelChanged && !modeChanged && !thinkingChanged && !optsChanged) {
      return;
    }

    const api = activeApi;
    const changeCount =
      Number(modelChanged) +
      Number(modeChanged) +
      Number(thinkingChanged) +
      Number(optsChanged);

    mutationChain = mutationChain.then(async () => {
      if (disposed || !connected()) return;
      const currentLiveProvider = hydratedProvider() ?? props.initialProvider ?? "";
      if (currentLiveProvider !== liveProvider) return;
      try {
        let resp: unknown = null;
        if (changeCount > 1 || optsChanged) {
          resp = await api.applyAgentConfig({
            agentId: props.agentId,
            ...(modelChanged
              ? nextModel === null
                ? { clearModel: true }
                : { modelId: nextModel }
              : {}),
            ...(modeChanged && nextMode ? { modeId: nextMode } : {}),
            ...(thinkingChanged
              ? nextThinking === null
                ? { clearThinking: true }
                : { thinkingOptionId: nextThinking }
              : {}),
            ...(optsChanged ? { optionsJson: JSON.stringify(optsPatch) } : {}),
            expectedProvider: liveProvider,
          });
        } else if (modelChanged) {
          resp = await api.setAgentModel(props.agentId, nextModel, liveProvider);
        } else if (modeChanged && nextMode) {
          resp = await api.setAgentMode(props.agentId, nextMode, liveProvider);
        } else if (thinkingChanged) {
          resp = await api.setAgentThinking(props.agentId, nextThinking, liveProvider);
        }
        if (disposed) return;
        const updatedAgent = (
          resp as { payload?: { agent?: HydratedAgentRecordShape } } | null
        )?.payload?.agent;
        if (updatedAgent) {
          applyAgentRecordHydration(updatedAgent);
        } else {
          batch(() => {
            if (modelChanged) hydratedModel.set(nextModel);
            if (modeChanged) hydratedMode.set(nextMode);
            if (thinkingChanged) hydratedThinking.set(nextThinking);
            if (optsChanged) hydratedOptions.set({ ...nextOpts });
            if (!stagedSwitch()) {
              hydrationRevision.update((v) => v + 1);
            }
          });
        }
      } catch (err) {
        if (disposed) return;
        const msg = String(err);
        batch(() => {
          composerError.set(msg);
          statusBanner.set(msg);
          if (!stagedSwitch()) {
            hydrationRevision.update((v) => v + 1);
          }
        });
      }
    });
  };

  const handleStop = async (): Promise<void> => {
    if (!activeApi) return;
    try {
      const resp = await activeApi.interruptAgent(props.agentId);
      const retracted = extractRetractedSteerTexts(resp);
      batch(() => {
        isRunning.set(false);
        activeTurnId.set(null);
        pendingPermissions.set([]);
        composerError.set(null);
        queueHeld.set(true);
        if (retracted.length > 0) {
          retractedSteerTexts.set(retracted);
        }
      });
      await refreshQueue();
    } catch (err) {
      if (!disposed) {
        const msg = err instanceof Error ? err.message : String(err);
        composerError.set(msg);
        statusBanner.set(`${t("agentStream.abortFailed")}: ${msg}`);
      }
    }
  };

  const handleRetryFromError = (): void => {
    if (props.readOnly || !activeApi || isRunning()) return;
    composerError.set(null);
    statusBanner.set(null);
    const lastPrompt = sentMessages()[0];
    if (lastPrompt && connected()) {
      const cmid = `retry_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
      void handleSend(lastPrompt, cmid, []).catch((err) => {
        if (!disposed) {
          const msg = err instanceof Error ? err.message : String(err);
          composerError.set(msg);
          statusBanner.set(msg);
        }
      });
      return;
    }
    void runGapResync();
  };

  // Register `mod+f` pane-find AND `escape` interrupt (when no overlay is open and turn is running).
  effect(() => {
    const unregisterFind = commandBus.registerCommand({
      id: COMMAND_IDS.paneFind,
      label: () => t("timelineDeep.findOpenLabel"),
      shortcut: "mod+f",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        findOpen.set(true);
      },
    });
    const unregisterInterrupt = commandBus.registerCommand({
      id: COMMAND_IDS.agentInterrupt,
      label: () => t("composer.stop"),
      shortcut: "escape",
      when: GLOBAL_NON_OVERLAY_WHEN,
      showInPalette: false,
      disabled: () => props.readOnly === true || !isRunning(),
      run: () => {
        void handleStop().catch((err) => {
          if (!disposed) statusBanner.set(String(err));
        });
      },
    });
    const unbindKeys = commandBus.bindKeymap();
    cleanup(() => {
      unbindKeys();
      unregisterFind();
      unregisterInterrupt();
    });
  });

  effect(() => {
    const hostId = props.hostId;
    const agentId = props.agentId;
    let stopTimeline: (() => void) | null = null;
    let stopRuntimeEvents: (() => void) | null = null;
    disposed = false;

    const handleRawNotification = (rawEvent: unknown): void => {
      const evt = rawEvent as {
        type?: string;
        payload?: {
          agentId?: string;
          agent?: HydratedAgentRecordShape;
          request?: PermissionRequestDto;
          requestId?: string;
          permissionId?: string;
          autoDeniedForSteer?: boolean;
          status?: string;
          meta?: { held?: boolean };
          event?: {
            type?: string;
            kind?: string;
            nextTurnPending?: boolean;
            error?: string | null;
            model?: string | null;
            thinking?: string | null;
            mode?: string | null;
            items?: unknown[];
            retractedSteerTexts?: unknown[];
            usage?: {
              inputTokens?: number;
              outputTokens?: number;
              contextWindowMaxTokens?: number;
            };
          };
        };
      };
      const payload = evt?.payload;
      const targetAgentId = payload?.agentId ?? payload?.agent?.id;
      if (!evt || !payload || targetAgentId !== agentId) return;
      if (evt.type === "agent_update" && payload.agent) {
        applyAgentRecordHydration(payload.agent);
        return;
      }
      if (evt.type === "agent_status" && typeof payload.status === "string") {
        const nextStatus = payload.status;
        batch(() => {
          isRunning.set(nextStatus === "running" || nextStatus === "initializing");
          if (nextStatus !== "running" && nextStatus !== "initializing") {
            activeTurnId.set(null);
          }
          if (nextStatus === "error" || nextStatus === "closed") {
            pendingPermissions.set([]);
          }
        });
        return;
      }
      const pid = payload.permissionId ?? payload.requestId;
      if (
        (evt.type === "agent_permission_request" || evt.type === "permission_requested") &&
        payload.request
      ) {
        const req = payload.request;
        pendingPermissions.update((prev) => {
          if (prev.some((p) => p.permissionId === req.permissionId)) return prev;
          return [...prev, req];
        });
      } else if (
        (evt.type === "agent_permission_resolved" || evt.type === "permission_resolved") &&
        pid
      ) {
        pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== pid));
        if (payload.autoDeniedForSteer) {
          statusBanner.set(t("composerTracks.steerAutoDeniedNotice"));
        }
      } else if (evt.type === "agent.queue.sync.update") {
        if (typeof payload.meta?.held === "boolean") {
          queueHeld.set(payload.meta.held);
        }
        void refreshQueue();
      } else if (evt.type === "agent.provider_subagents.update") {
        void refreshSubagents();
      } else if (evt.type === "agent_stream" && payload.event) {
        const streamEv = payload.event;
        const evTag = streamEv.type ?? streamEv.kind;
        if (evTag === "tasks_updated") {
          const nextTasks = parseTaskItemsArray(streamEv.items);
          if (nextTasks.length > 0) {
            tasks.set(nextTasks);
          }
        } else if (
          evTag === "turn_completed" ||
          evTag === "turn_failed" ||
          evTag === "turn_canceled"
        ) {
          if (!streamEv.nextTurnPending) {
            batch(() => {
              isRunning.set(false);
              activeTurnId.set(null);
            });
          }
          if (
            (evTag === "turn_failed" || typeof streamEv.error === "string") &&
            typeof streamEv.error === "string" &&
            streamEv.error.trim().length > 0
          ) {
            batch(() => {
              pendingPermissions.set([]);
              composerError.set(streamEv.error ?? null);
            });
          }
          if (streamEv.usage) {
            if (typeof streamEv.usage.inputTokens === "number") {
              inputTokens.set(streamEv.usage.inputTokens);
            }
            if (typeof streamEv.usage.outputTokens === "number") {
              outputTokens.set(streamEv.usage.outputTokens);
            }
            if (typeof streamEv.usage.contextWindowMaxTokens === "number") {
              contextMaxTokens.set(streamEv.usage.contextWindowMaxTokens);
            }
          }
          if (
            evTag === "turn_completed" &&
            Array.isArray(streamEv.retractedSteerTexts) &&
            streamEv.retractedSteerTexts.length > 0
          ) {
            const texts = extractRetractedSteerTexts({ payload: streamEv });
            if (texts.length > 0) {
              retractedSteerTexts.set(texts);
            }
          }
          void refreshQueue();
          void refreshSubagents();
          if (heartbeats().length > 0) {
            void refreshHeartbeats();
          }
        } else if (evTag === "heartbeat_triggered") {
          void refreshHeartbeats();
        } else if (evTag === "permission_requested" || evTag === "permission_resolved") {
          void fetchPendingPermissions();
        } else if (evTag === "model_changed") {
          batch(() => {
            if (streamEv.model !== undefined) {
              hydratedModel.set(streamEv.model ?? null);
            }
            if (streamEv.thinking !== undefined) {
              hydratedThinking.set(streamEv.thinking ?? null);
            }
            if (streamEv.mode !== undefined) {
              hydratedMode.set(streamEv.mode ?? null);
            }
            if (!stagedSwitch()) {
              hydrationRevision.update((v) => v + 1);
            }
          });
        } else if (evTag === "usage_updated" && streamEv.usage) {
          if (typeof streamEv.usage.inputTokens === "number") {
            inputTokens.set(streamEv.usage.inputTokens);
          }
          if (typeof streamEv.usage.outputTokens === "number") {
            outputTokens.set(streamEv.usage.outputTokens);
          }
          if (typeof streamEv.usage.contextWindowMaxTokens === "number") {
            contextMaxTokens.set(streamEv.usage.contextWindowMaxTokens);
          }
        }
      } else if (evt.type === "agent_archived") {
        const ts = new Date().toISOString();
        archivedAt.set(ts);
        if (props.workspaceId) {
          recordArchivedAgent({
            id: agentId,
            hostId,
            workspaceId: props.workspaceId,
            title: props.title ?? null,
            provider: hydratedProvider() ?? "pi",
            archivedAt: ts,
          });
        }
      } else if (evt.type === "agent_unarchived") {
        archivedAt.set(null);
        if (props.workspaceId) {
          removeArchivedAgentRecord(hostId, props.workspaceId, agentId);
        }
      }
    };

    void (async () => {
      try {
        stopRuntimeEvents = await HostRuntime.onEvent((evt) => {
          if (evt.hostId !== hostId) return;
          if (evt.kind === "disconnected") {
            connected.set(false);
            statusBanner.set(t("timeline.reconnecting"));
            if (voiceSessionStore.hostId() === hostId) {
              void voiceSessionStore.handleHostDisconnect();
            }
          } else if (evt.kind === "connected" || evt.kind === "subscriptionsRestored") {
            connected.set(true);
            statusBanner.set(t("timeline.resyncComplete"));
            void runGapResync();
          } else if (evt.kind === "notification" && evt.detail) {
            try {
              handleRawNotification(JSON.parse(evt.detail));
            } catch {
              // Ignore malformed notification JSON payloads.
            }
          }
        });
      } catch {
        // Ignore listener setup errors on stub platforms.
      }

      if (disposed) return;

      try {
        activeApi = HostRuntime.getApi(hostId);
        apiReady.set(true);
        // Single owned timeline subscription per (hostId, agentId).
        stopTimeline = activeApi.subscribeTimelineReduced(agentId, 24, (batch) => {
          applyBatch(batch);
        });
      } catch (err) {
        activeApi = null;
        apiReady.set(false);
        statusBanner.set(String(err));
        return;
      }

      if (activeApi) {
        const isLive =
          HostRuntime.listHosts().find((h) => h.hostId === hostId)?.state === "connected";
        connected.set(isLive);
        if (isLive) {
          try {
            await fetchAndApply("replace", {
              direction: "tail",
              wholeTurns: true,
              limit: 40,
            });
            await Promise.all([
              fetchPendingPermissions(),
              refreshQueue(),
              refreshSubagents(),
              refreshHeartbeats(),
            ]);
          } catch (err) {
            statusBanner.set(String(err));
          }
        }
      }
    })();

    cleanup(() => {
      disposed = true;
      stopTimeline?.();
      stopRuntimeEvents?.();
      activeApi?.dispose();
      activeApi = null;
      apiReady.set(false);
    });
  });

  return (
    <View
      testID={props.testID ?? `agent-session-pane-${props.agentId}`}
      class="min-h-0 flex-1 bg-background"
    >
      {/* Compact session header (hidden when hosted inside Paseo-aligned WorkspaceScreen tab bar) */}
      {props.hideHeader ? null : (
      <View class="flex-row items-center justify-between gap-2 border-b border-border bg-card px-3 py-2">
        <View class="min-w-0 flex-1 flex-row flex-wrap items-center gap-2">
          <Text role="header" class="text-sm font-semibold text-foreground">
            {props.title ?? t("shell.dock.agentTab")}
          </Text>
          {() => (
            <StatusPill
              testID="agent-session-status-pill"
              size="sm"
              tone={connected() ? (isRunning() ? "info" : "success") : "warning"}
              dot
            >
              {!connected()
                ? t("shell.sidebar.disconnected")
                : isRunning()
                  ? t("timeline.running")
                  : t("timeline.idle")}
            </StatusPill>
          )}
          {props.readOnly ? (
            <Badge testID="agent-session-readonly-badge" variant="secondary" size="sm">
              {t("timelineDeep.readOnlySubagentBadge")}
            </Badge>
          ) : null}
          {props.reducedMotion ? (
            <Badge testID="agent-session-reduced-motion-badge" variant="outline" size="sm">
              {t("timeline.reducedMotionBadge")}
            </Badge>
          ) : null}
        </View>
        <View class="flex-row items-center gap-1">
          {props.readOnly ? null : (
            <IconButton
              testID="agent-session-voice-btn"
              icon="audio-lines"
              size="sm"
              variant="ghost"
              selected={
                voiceSessionStore.panelOpen() &&
                voiceSessionStore.agentId() === props.agentId
              }
              accessibilityLabel={t("voice.realtime.entryA11y")}
              onPress={() => {
                let adapter: ReturnType<typeof createHostApiVoiceAdapter> | null = null;
                try {
                  const voiceApi = HostRuntime.getApi(props.hostId);
                  adapter = createHostApiVoiceAdapter(voiceApi, { owned: true });
                } catch {
                  adapter = null;
                }
                if (!platform.desktop) {
                  pushMobileSheetTab({
                    id: "realtime-voice",
                    target: {
                      kind: "custom",
                      key: "realtime-voice",
                      title: t("voice.realtime.sheetTitle"),
                    },
                    detents: ["medium", "large"],
                  });
                }
                void voiceSessionStore.openPanel({
                  hostId: props.hostId,
                  agentId: props.agentId,
                  adapter,
                  autoStart: Boolean(adapter),
                });
              }}
            />
          )}
          <IconButton
            testID="agent-session-find-btn"
            icon="search"
            size="sm"
            variant="ghost"
            accessibilityLabel={t("timelineDeep.findOpenLabel")}
            onPress={() => {
              findOpen.update((v) => !v);
            }}
          />
          {() => {
            const agentPanels = listPluginPanels("side");
            if (agentPanels.length === 0) return null;
            return (
              <Menu
                testID="agent-session-plugin-panels-menu"
                trigger={
                  <View
                    testID="agent-session-plugin-panels-btn"
                    role="button"
                    focusable
                    accessibilityLabel={t("workspaceHeader.sidePlugin")}
                    class="size-7 items-center justify-center rounded-md hover:bg-surface-hover"
                  >
                    <Icon name="blocks" size="sm" tone="muted-foreground" />
                  </View>
                }
              >
                {agentPanels.map((panel) => (
                  <MenuItem
                    testID={`agent-session-plugin-panel-${panel.pluginId}-${panel.id}`}
                    icon={panel.icon ?? "blocks"}
                    onSelect={() => {
                      if (props.onOpenPluginPanel) {
                        props.onOpenPluginPanel(panel, props.agentId);
                      } else {
                        inlineAgentPluginPanel.update((cur) =>
                          cur && cur.pluginId === panel.pluginId && cur.panelId === panel.id
                            ? null
                            : { pluginId: panel.pluginId, panelId: panel.id },
                        );
                      }
                    }}
                  >
                    {resolvePluginTitle(
                      panel.title,
                      {
                        hostId: props.hostId,
                        params: { agentId: props.agentId },
                        t: (k, p) => translatePlugin(panel.pluginId, k, p),
                      },
                      panel.id,
                    )}
                  </MenuItem>
                ))}
              </Menu>
            );
          }}
          <Button
            testID="agent-session-resync-btn"
            variant="ghost"
            size="sm"
            onPress={() => void runGapResync()}
          >
            {t("timeline.resyncAction")}
          </Button>
        </View>
      </View>
      )}

      {/* Inline agent-context plugin panel when hosted standalone without WorkspaceScreen */}
      {() => {
        const active = inlineAgentPluginPanel();
        if (!active) return null;
        return (
          <View
            testID="agent-session-inline-plugin-panel"
            class="max-h-72 border-b border-border bg-surface-1"
          >
            <View class="flex-row items-center justify-end border-b border-border px-2 py-1">
              <IconButton
                testID="agent-session-inline-plugin-panel-close"
                icon="x"
                size="sm"
                variant="ghost"
                accessibilityLabel={t("ui.dismiss")}
                onPress={() => inlineAgentPluginPanel.set(null)}
              />
            </View>
            <PluginPanelHost
              pluginId={active.pluginId}
              panelId={active.panelId}
              initialHostId={props.hostId}
              rawParams={{ agentId: props.agentId }}
              tabId={`agent-panel:${props.agentId}:${active.pluginId}:${active.panelId}`}
            />
          </View>
        );
      }}

      {/* `pane-find` bar */}
      {() =>
        findOpen() ? (
          <PaneFindBar
            query={findQuery()}
            totalMatches={findResult()?.totalMatches ?? 0}
            activeIndex={findResult()?.activeIndex ?? null}
            limitNote={findResult()?.note}
            onQueryChange={(value) => {
              findQuery.set(value);
              void runPaneFind(value, 0);
            }}
            onPrev={() => {
              const current = findResult();
              if (!current || current.totalMatches <= 0) return;
              const prevIdx = (current.activeIndex ?? 0) - 1;
              void runPaneFind(findQuery(), prevIdx);
            }}
            onNext={() => {
              const current = findResult();
              if (!current || current.totalMatches <= 0) return;
              const nextIdx = (current.activeIndex ?? 0) + 1;
              void runPaneFind(findQuery(), nextIdx);
            }}
            onClose={() => {
              findOpen.set(false);
              findQuery.set("");
              findResult.set(null);
            }}
          />
        ) : null
      }

      {/* Post-restart / disconnect unsettled Rewind `unknown` recovery guidance */}
      {() => {
        const detail = rewindUnknownDetail();
        if (!detail) return null;
        return (
          <Surface
            testID="rewind-unknown-recovery-banner"
            variant="card"
            class="gap-2 border-b border-warning/60 bg-muted px-3 py-2"
          >
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("timelineDeep.rewindUnknownTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("timelineDeep.rewindUnknownGuidance")}
            </Text>
            <View class="flex-row items-center gap-2">
              <Button
                testID="rewind-unknown-resync-btn"
                variant="outline"
                size="sm"
                onPress={() => {
                  rewindUnknownDetail.set(null);
                  void runGapResync();
                }}
              >
                {t("timelineDeep.rewindUnknownResync")}
              </Button>
              <Button
                testID="rewind-unknown-dismiss-btn"
                variant="ghost"
                size="sm"
                onPress={() => rewindUnknownDetail.set(null)}
              >
                {t("timelineDeep.rewindUnknownDismiss")}
              </Button>
            </View>
          </Surface>
        );
      }}

      {/* Fork result feedback bar */}
      {() => {
        const notice = lastForkNotice();
        if (!notice) return null;
        return (
          <View
            testID="fork-result-notice"
            class="flex-row items-center justify-between gap-2 border-b border-border bg-accent/40 px-3 py-1.5"
          >
            <Text class="flex-1 text-xs font-medium text-foreground">{notice}</Text>
            <IconButton
              icon="x"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("ui.dismiss")}
              onPress={() => lastForkNotice.set(null)}
            />
          </View>
        );
      }}

      <AgentTimeline
        items={renderedTimelineItems()}
        hostId={props.hostId}
        workspaceId={props.workspaceId}
        agentId={props.agentId}
        isRunning={isRunning()}
        activeTurnId={activeTurnId()}
        hasOlder={hasOlder()}
        loadingOlder={loadingOlder()}
        providerId={props.initialProvider}
        gapResyncing={gapResyncing()}
        statusBanner={statusBanner()}
        inputTokens={inputTokens()}
        outputTokens={outputTokens()}
        reducedMotion={props.reducedMotion}
        readOnly={props.readOnly}
        findMatches={findResult()?.matches}
        activeFindIndex={findResult()?.activeIndex}
        listRef={(r) => {
          listRef = r;
        }}
        onDisplayEntriesChange={(entries) => {
          currentDisplayEntries = entries;
        }}
        onLoadOlder={() => void loadOlderTurns()}
        onRequestRewind={(summary) => void handleRequestRewind(summary)}
        onRequestUserRewind={(input) => void handleUserRewind(input)}
        onRetry={props.readOnly ? undefined : handleRetryFromError}
        onFork={(summary, target) => void handleFork(summary, target)}
        onWorkspaceLinkJump={props.onWorkspaceLinkJump}
        bottomSlot={(() => {
          const pending = pendingPermissions();
          if (pending.length === 0) return null;
          return (
            <View testID="pending-approvals-tray" class="gap-2 pb-4 pt-2">
              {pending.map((req) =>
                req.isQuestion ? (
                  <QuestionStepCard
                    request={req}
                    busy={permissionBusy()}
                    onSubmitAnswers={(pid, answers) => void handleQuestionSubmit(pid, answers)}
                    onCancelAll={(pid) => void handleQuestionCancelAll(pid)}
                  />
                ) : (
                  <PermissionApprovalCard
                    request={req}
                    busy={permissionBusy()}
                    onSelectOption={(pid, oid) => void handlePermissionOption(pid, oid)}
                    onCancel={(pid) => void handlePermissionCancel(pid)}
                  />
                ),
              )}
            </View>
          );
        })()}
      />

      {() => {
        if (props.readOnly) return null;
        if (archivedAt()) {
          return (
            <ArchivedAgentCallout
              hostId={props.hostId}
              agentId={props.agentId}
              workspaceId={props.workspaceId}
              onUnarchived={() => {
                archivedAt.set(null);
                void fetchPendingPermissions();
              }}
            />
          );
        }
        const pid = parentAgentId();
        return (
          <View class="w-full">
            {pid ? (
              <View class="w-full items-center px-4 pb-1">
                <View class="w-full max-w-[820px] flex-row items-center">
                  <ParentAgentPill
                    parentTitle={parentAgentTitle()}
                    parentRunning={parentAgentRunning()}
                    onOpenParent={
                      props.onOpenParentAgent
                        ? () => props.onOpenParentAgent?.(pid)
                        : undefined
                    }
                  />
                </View>
              </View>
            ) : null}
            <RichComposer
              hostId={props.hostId}
              workspaceId={props.workspaceId ?? props.hostId}
              agentId={props.agentId}
              cwd={props.cwd}
              getApi={() => activeApi}
              apiReady={apiReady()}
              initialProvider={hydratedProvider()}
              initialModel={hydratedModel()}
              initialMode={hydratedMode()}
              initialThinking={hydratedThinking()}
              initialOptions={hydratedOptions()}
              hydrationRevision={hydrationRevision()}
              externalError={composerError()}
              contextInputTokens={inputTokens()}
              contextOutputTokens={outputTokens()}
              contextMaxTokens={contextMaxTokens()}
              diffStats={props.diffStats}
              onOpenChanges={props.onOpenChanges}
              paseoCompact={props.hideHeader}
              connected={connected()}
              isRunning={isRunning()}
              queueItems={queueItems()}
              queueHeld={queueHeld()}
              onEditQueueItem={handleEditQueueItem}
              onReorderQueueItem={handleReorderQueueItem}
              onPromoteQueueItem={handlePromoteQueueItem}
              onWithdrawQueueItem={handleWithdrawQueueItem}
              onResumeQueue={handleResumeQueue}
              subagents={subagents()}
              onOpenSubagentDesktop={props.onOpenSubagentDesktop}
              onOpenSubagentMobile={props.onOpenSubagentMobile}
              tasks={tasks()}
              heartbeats={heartbeats()}
              onCreateHeartbeat={handleCreateHeartbeat}
              onUpdateHeartbeat={handleUpdateHeartbeat}
              onDeleteHeartbeat={handleDeleteHeartbeat}
              onTriggerHeartbeat={handleTriggerHeartbeat}
              onRefreshHeartbeats={refreshHeartbeats}
              pendingPermissionCount={pendingPermissions().filter((p) => !p.isQuestion).length}
              retractedSteerTexts={retractedSteerTexts()}
              onDismissRetractedSteers={() => retractedSteerTexts.set([])}
              supportsSteerOverride={props.supportsSteerOverride}
              onSend={handleSend}
              onSteer={handleSteer}
              onStop={handleStop}
              onOpenVoiceMode={() => {
                let adapter: ReturnType<typeof createHostApiVoiceAdapter> | null = null;
                try {
                  const voiceApi = HostRuntime.getApi(props.hostId);
                  adapter = createHostApiVoiceAdapter(voiceApi, { owned: true });
                } catch {
                  adapter = null;
                }
                if (!platform.desktop) {
                  pushMobileSheetTab({
                    id: "realtime-voice",
                    target: {
                      kind: "custom",
                      key: "realtime-voice",
                      title: t("voice.realtime.sheetTitle"),
                    },
                    detents: ["medium", "large"],
                  });
                }
                void voiceSessionStore.openPanel({
                  hostId: props.hostId,
                  agentId: props.agentId,
                  adapter,
                  autoStart: Boolean(adapter),
                });
              }}
              onOptionsChange={handleOptionsChange}
              sentMessages={sentMessages()}
              stagedProviderSwitch={(() => {
                const sw = stagedSwitch();
                if (!sw) return null;
                return {
                  provider: sw.provider,
                  providerLabel: resolveProviderLabel([], sw.provider),
                  model: sw.model,
                  modelLabel: sw.model,
                };
              })()}
              onCancelStagedSwitch={() => {
                stagedSwitch.set(null);
                composerError.set(null);
                hydrationRevision.update((v) => v + 1);
              }}
              onArchiveAgent={props.onArchiveAgent}
              onReplaceWithDraft={props.onReplaceWithDraft}
              editorRef={props.editorRef}
              composerHandle={(h) => {
                composerHandleRef = h;
                props.composerHandle?.(h);
              }}
              forceDesktop={props.forceDesktopComposer}
            />
          </View>
        );
      }}
    </View>
  );
}

export interface SubagentTimelinePaneProps {
  /** Owning host ID. */
  hostId: string;
  /** Parent agent session ID. */
  parentAgentId: string;
  /** Read-only `child_session` subagent ID. */
  subagentId: string;
  /** Optional display title. */
  title?: string;
  /** Optional parent agent title for `ParentAgentCallout`. */
  parentTitle?: string | null;
  /** Optional parent agent provider icon ID. */
  parentProvider?: string | null;
  /** Whether the parent agent is currently running. */
  parentRunning?: boolean;
  /** Optional handler to jump back to the parent agent session. */
  onOpenParentAgent?: (parentAgentId: string) => void;
  /** Optional workspace diff stat summary (`+X -Y`) for the above-composer diff pill. */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Optional handler invoked by `/exit` (`/quit`, `/q`) to archive the current agent. */
  onArchiveAgent?: () => Promise<void>;
  /** Optional handler invoked by `/clear` (`/new`) to archive this agent and open a fresh draft tab. */
  onReplaceWithDraft?: (selection: DraftOptionSelection) => Promise<void>;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Read-only pane rendering a provider `child_session` subagent timeline inside
 * a Desktop `DockArea` pane or **Side pane**.
 */
export function SubagentTimelinePane(props: SubagentTimelinePaneProps): JSX.Element {
  const items = signal<TimelineItemDto[]>([]);
  const loading = signal(true);
  const error = signal<string | null>(null);

  effect(() => {
    const hostId = props.hostId;
    const parentAgentId = props.parentAgentId;
    const subagentId = props.subagentId;
    let active = true;
    let api: HostApi | null = null;
    queueMicrotask(() => {
      if (!active) return;
      loading.set(true);
      error.set(null);
      try {
        api = HostRuntime.getApi(hostId);
        void api
          .fetchSubagentTimeline(parentAgentId, subagentId)
          .then((resp) => {
            if (!active) return;
            const payload = (resp as { payload?: { page?: { rows?: unknown[] } } })?.payload;
            const rawRows = Array.isArray(payload?.page?.rows) ? payload.page.rows : [];
            const parsed: TimelineItemDto[] = [];
            for (let i = 0; i < rawRows.length; i++) {
              const r = rawRows[i] as {
                seq?: number;
                turnId?: string;
                timestamp?: string;
                item?: Record<string, unknown>;
              };
              const itemObj = (r?.item && typeof r.item === "object" ? r.item : {}) as Record<
                string,
                unknown
              >;
              const itemType =
                typeof itemObj.type === "string"
                  ? itemObj.type
                  : typeof itemObj.itemType === "string"
                    ? itemObj.itemType
                    : "assistant_message";
              const seq = typeof r?.seq === "number" ? r.seq : i + 1;
              parsed.push({
                id: `sub-${subagentId}-${seq}`,
                provider: "",
                itemType,
                seqStart: seq,
                seqEnd: seq,
                turnId: typeof r?.turnId === "string" ? r.turnId : undefined,
                turnTrigger: itemType === "user_message",
                timestamp: typeof r?.timestamp === "string" ? r.timestamp : "",
                streaming: false,
                item: itemObj,
              });
            }
            items.set(parsed);
          })
          .catch((err) => {
            if (active) error.set(String(err));
          })
          .finally(() => {
            if (active) loading.set(false);
          });
      } catch (err) {
        error.set(String(err));
        loading.set(false);
      }
    });
    cleanup(() => {
      active = false;
      api?.dispose();
    });
  });

  return (
    <View
      testID={props.testID ?? `subagent-timeline-pane-${props.subagentId}`}
      class="min-h-0 flex-1 bg-background"
    >
      {/* ParentAgentCallout */}
      <View class="flex-row items-center justify-between gap-2 border-b border-border bg-surface-1 px-4 py-2">
        <View class="min-w-0 flex-row items-center gap-2">
          <Icon name="bot" size="sm" tone="muted-foreground" />
          <Text role="header" class="truncate text-sm font-medium text-foreground">
            {t("composerTracks.subagentPaneTitle", {
              title: props.title ?? props.subagentId,
            })}
          </Text>
          <Badge variant="secondary" size="sm">
            {t("composerTracks.subagentsReadOnlyBadge")}
          </Badge>
        </View>
      </View>

      {() => {
        if (error()) {
          return (
            <View class="p-4">
              <Text class="text-xs text-status-danger">{error()}</Text>
            </View>
          );
        }
        if (loading()) {
          return (
            <View class="items-center justify-center p-8">
              <Text class="text-xs text-muted-foreground">{t("ui.pending")}</Text>
            </View>
          );
        }
        if (items().length === 0) {
          return (
            <View class="items-center justify-center p-8">
              <Text class="text-xs text-muted-foreground">
                {t("composerTracks.subagentPaneEmpty")}
              </Text>
            </View>
          );
        }
        return (
          <AgentTimeline
            testID={`subagent-timeline-list-${props.subagentId}`}
            items={items()}
            isRunning={false}
            hasOlder={false}
            readOnly
          />
        );
      }}

      <ParentAgentCallout
        parentTitle={props.parentTitle}
        parentProvider={props.parentProvider}
        parentRunning={props.parentRunning}
        onOpenParent={
          props.onOpenParentAgent
            ? () => props.onOpenParentAgent?.(props.parentAgentId)
            : undefined
        }
      />
    </View>
  );
}
