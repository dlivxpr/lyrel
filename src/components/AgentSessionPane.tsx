import { batch, cleanup, effect, List, platform, Scroll, signal, Text, View, type JSX, type ListRef } from "nsh";
import { t } from "nsh/i18n";
import {
  HostRuntime,
  type HostApi,
  type PaneFindResultDto,
  type TimelineBatchDto,
  type TimelineItemDto,
} from "lyrel-native";
import { COMMAND_IDS, commandBus, GLOBAL_NON_OVERLAY_WHEN } from "../actions";
import { pushMobileSheetTab } from "../store";
import { createHostApiVoiceAdapter, voiceSessionStore } from "../voice";
import {
  extractRetractedSteerTexts,
  filterVisibleSubagents,
  mergeSubagents,
  parseChildAgentsForParent,
  parseHeartbeatListResponse,
  parseQueueListResponse,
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
  AlertDialog,
  Badge,
  Button,
  IconButton,
  StatusPill,
  Surface,
  TextView,
  type RichEditorRef,
} from "../ui";
import { AgentTimeline } from "./AgentTimeline";
import { PaneFindBar } from "./PaneFindBar";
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
  const hydratedProvider = signal<string | undefined>(props.initialProvider);
  const hydratedModel = signal<string | undefined>(props.initialModel);
  const hydratedThinking = signal<string | undefined>(props.initialThinking);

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
          agent?: {
            provider?: string;
            model?: string | null;
            thinking?: string | null;
          };
        };
      };
      if (!disposed) {
        if (Array.isArray(resp?.payload?.pendingPermissions)) {
          pendingPermissions.set(resp.payload.pendingPermissions);
        }
        const rec = resp?.payload?.agent;
        if (rec) {
          if (typeof rec.provider === "string" && rec.provider) {
            hydratedProvider.set(rec.provider);
          }
          if (typeof rec.model === "string" && rec.model) {
            hydratedModel.set(rec.model);
          }
          if (typeof rec.thinking === "string" && rec.thinking) {
            hydratedThinking.set(rec.thinking);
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
      // Ignore transient queue hydrate failures.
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
    try {
      const resp = await activeApi.manageHeartbeat(props.agentId, "list", {});
      if (!disposed && seq === heartbeatSeq) {
        heartbeats.set(parseHeartbeatListResponse(resp));
      }
    } catch {
      // Ignore transient heartbeat hydrate failures.
    }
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
      await activeApi.replyPermission(props.agentId, permissionId, {
        optionId,
        cancelled: false,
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

  const handleSend = async (
    text: string,
    clientMessageId: string,
    attachments: Array<Record<string, unknown>>,
  ): Promise<unknown> => {
    if (props.readOnly) return null;
    if (!activeApi) {
      throw new Error(t("composer.disconnected"));
    }
    const res = await activeApi.sendPrompt(props.agentId, {
      text,
      clientMessageId,
      attachments,
    });
    await refreshQueue();
    // Standard chat behavior: submitting a new prompt returns the viewport to the latest turn.
    listRef?.scrollToEnd({ animated: false });
    return res;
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
    await activeApi.manageHeartbeat(props.agentId, "create", {
      label: input.label,
      cron: input.cron,
      prompt: input.prompt,
      enabled: input.enabled,
    });
    await refreshHeartbeats();
  };

  const handleUpdateHeartbeat = async (
    heartbeatId: string,
    patch: Partial<HeartbeatDraftInput>,
  ): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    await activeApi.manageHeartbeat(props.agentId, "update", {
      heartbeatId,
      ...patch,
    });
    await refreshHeartbeats();
  };

  const handleDeleteHeartbeat = async (heartbeatId: string): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    await activeApi.manageHeartbeat(props.agentId, "delete", { heartbeatId });
    await refreshHeartbeats();
  };

  const handleTriggerHeartbeat = async (heartbeatId: string): Promise<void> => {
    if (!activeApi) return;
    heartbeatSeq += 1;
    const target = heartbeats().find((h) => h.id === heartbeatId);
    await activeApi.manageHeartbeat(props.agentId, "trigger", { heartbeatId });
    await refreshHeartbeats();
    if (target) {
      statusBanner.set(t("composerTracks.heartbeatTriggeredNotice", { label: target.label }));
    }
  };

  let lastAppliedOptions: DraftOptionSelection | null = null;

  const handleOptionsChange = (next: DraftOptionSelection): void => {
    if (!activeApi || !connected()) return;
    const api = activeApi;
    const prev = lastAppliedOptions;
    lastAppliedOptions = {
      ...next,
      options: next.options ? { ...next.options } : {},
    };

    if (next.model && (!prev || prev.model !== next.model)) {
      void api
        .rawRpc(
          { type: "set_agent_model_request", agentId: props.agentId, model: next.model },
          false,
          10_000,
        )
        .catch((err) => {
          if (!disposed) statusBanner.set(String(err));
        });
    }
    if (next.mode && (!prev || prev.mode !== next.mode)) {
      void api
        .rawRpc(
          { type: "set_agent_mode_request", agentId: props.agentId, mode: next.mode },
          false,
          10_000,
        )
        .catch((err) => {
          if (!disposed) statusBanner.set(String(err));
        });
    }
    if (!prev || prev.thinking !== next.thinking) {
      if (next.thinking !== null || prev !== null) {
        void api
          .rawRpc(
            {
              type: "set_agent_thinking_request",
              agentId: props.agentId,
              thinking: next.thinking,
            },
            false,
            10_000,
          )
          .catch((err) => {
            if (!disposed) statusBanner.set(String(err));
          });
      }
    }
    const prevOptsJson = JSON.stringify(prev?.options ?? {});
    const nextOptsJson = JSON.stringify(next.options ?? {});
    if (
      next.options &&
      Object.keys(next.options).length > 0 &&
      prevOptsJson !== nextOptsJson
    ) {
      void api
        .rawRpc(
          {
            type: "agent.config.apply.request",
            agentId: props.agentId,
            providerOptions: next.options,
          },
          false,
          10_000,
        )
        .catch((err) => {
          if (!disposed) statusBanner.set(String(err));
        });
    }
  };

  const handleStop = async (): Promise<void> => {
    if (!activeApi) return;
    const resp = await activeApi.interruptAgent(props.agentId);
    const retracted = extractRetractedSteerTexts(resp);
    batch(() => {
      queueHeld.set(true);
      if (retracted.length > 0) {
        retractedSteerTexts.set(retracted);
      }
    });
    await refreshQueue();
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
          request?: PermissionRequestDto;
          permissionId?: string;
          autoDeniedForSteer?: boolean;
          meta?: { held?: boolean };
          event?: {
            kind?: string;
            items?: unknown[];
            retractedSteerTexts?: unknown[];
          };
        };
      };
      if (!evt || evt.payload?.agentId !== agentId) return;
      if (evt.type === "agent_permission_request" && evt.payload.request) {
        const req = evt.payload.request;
        pendingPermissions.update((prev) => {
          if (prev.some((p) => p.permissionId === req.permissionId)) return prev;
          return [...prev, req];
        });
      } else if (evt.type === "agent_permission_resolved" && evt.payload.permissionId) {
        const pid = evt.payload.permissionId;
        pendingPermissions.update((prev) => prev.filter((p) => p.permissionId !== pid));
        if (evt.payload.autoDeniedForSteer) {
          statusBanner.set(t("composerTracks.steerAutoDeniedNotice"));
        }
      } else if (evt.type === "agent.queue.sync.update") {
        if (typeof evt.payload.meta?.held === "boolean") {
          queueHeld.set(evt.payload.meta.held);
        }
        void refreshQueue();
      } else if (evt.type === "agent.provider_subagents.update") {
        void refreshSubagents();
      } else if (evt.type === "agent_stream" && evt.payload.event) {
        const streamEv = evt.payload.event;
        if (streamEv.kind === "tasks_updated") {
          const nextTasks = parseTaskItemsArray(streamEv.items);
          if (nextTasks.length > 0) {
            tasks.set(nextTasks);
          }
        } else if (
          streamEv.kind === "turn_completed" &&
          Array.isArray(streamEv.retractedSteerTexts) &&
          streamEv.retractedSteerTexts.length > 0
        ) {
          const texts = extractRetractedSteerTexts({ payload: streamEv });
          if (texts.length > 0) {
            retractedSteerTexts.set(texts);
          }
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
        items={items()}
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
        onFork={(summary, target) => void handleFork(summary, target)}
        onWorkspaceLinkJump={props.onWorkspaceLinkJump}
      />

      {/* Pinned pending Permission & multi-step Question cards (outside recycled List rows) */}
      {() => {
        const pending = pendingPermissions();
        if (pending.length === 0) return null;
        return (
          <Scroll testID="pending-approvals-tray" class="max-h-60 border-t border-border bg-muted/40">
            <View class="gap-2 p-2.5">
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
          </Scroll>
        );
      }}

      {props.readOnly ? null : (
        <RichComposer
          workspaceId={props.workspaceId ?? props.hostId}
          agentId={props.agentId}
          cwd={props.cwd}
          getApi={() => activeApi}
          apiReady={apiReady()}
          initialProvider={hydratedProvider()}
          initialModel={hydratedModel()}
          initialThinking={hydratedThinking()}
          contextInputTokens={inputTokens()}
          contextOutputTokens={outputTokens()}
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
          editorRef={props.editorRef}
          composerHandle={(h) => {
            composerHandleRef = h;
            props.composerHandle?.(h);
          }}
          forceDesktop={props.forceDesktopComposer}
        />
      )}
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
  /** Optional workspace diff stat summary (`+X -Y`) for the above-composer diff pill. */
  diffStats?: { additions: number; deletions: number; files?: number } | null;
  /** Opens the Changes panel when clicking the above-composer diff stat pill. */
  onOpenChanges?: () => void;
  /** Optional stable test identifier. */
  testID?: string;
}

/**
 * Read-only pane rendering a provider `child_session` subagent timeline inside
 * a Desktop `DockArea` pane or **Side pane**.
 */
export function SubagentTimelinePane(props: SubagentTimelinePaneProps): JSX.Element {
  const rows = signal<Array<{ id: string; text: string }>>([]);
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
            const parsed: Array<{ id: string; text: string }> = [];
            for (let i = 0; i < rawRows.length; i++) {
              const r = rawRows[i] as { seq?: number; item?: { text?: unknown } };
              const text =
                typeof r?.item?.text === "string"
                  ? r.item.text
                  : `\`\`\`json\n${JSON.stringify(r?.item ?? r, null, 2)}\n\`\`\``;
              parsed.push({ id: `row-${r?.seq ?? i}`, text });
            }
            rows.set(parsed);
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
      class="min-h-0 flex-1 gap-2 bg-background p-3"
    >
      <View class="flex-row flex-wrap items-center justify-between gap-2 border-b border-border pb-2">
        <View class="flex-row flex-wrap items-center gap-2">
          <Text role="header" class="text-sm font-semibold text-foreground">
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
          return <Text class="text-xs text-destructive">{error()}</Text>;
        }
        if (loading()) {
          return <Text class="text-xs text-muted-foreground">{t("ui.pending")}</Text>;
        }
        const list = rows();
        if (list.length === 0) {
          return (
            <Text class="text-xs text-muted-foreground">
              {t("composerTracks.subagentPaneEmpty")}
            </Text>
          );
        }
        return (
          <List
            testID={`subagent-timeline-list-${props.subagentId}`}
            each={list}
            keyExtractor={(entry) => entry.id}
            estimatedItemSize={72}
            class="min-h-0 flex-1"
            contentClass="gap-2 pb-2"
          >
            {(entryAccessor) => (
              <Surface variant="card" class="border border-border p-3">
                <TextView markdown={entryAccessor().text} />
              </Surface>
            )}
          </List>
        );
      }}
    </View>
  );
}
