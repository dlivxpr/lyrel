import { batch, cleanup, effect, platform, signal, Text, View, type JSX } from "nsh";
import { t } from "nsh/i18n";
import { HostRuntime, type HostApi } from "lyrel-native";
import { COMMAND_IDS, commandBus, GLOBAL_NON_OVERLAY_WHEN } from "../actions";
import { defaultSendBehavior, pushMobileSheetTab } from "../store";
import {
  recordArchivedAgent,
  removeArchivedAgentRecord,
} from "../store/archived_agents_store";
import { createHostApiVoiceAdapter, voiceSessionStore } from "../voice";
import { resolveProviderLabel } from "../composer/draft_options";
import {
  extractRetractedSteerTexts,
  RichComposer,
  type DraftOptionSelection,
  type RichComposerHandle,
  type SubagentTrackItem,
} from "../composer";
import {
  listPluginPanels,
  PluginPanelHost,
  resolvePluginTitle,
  translatePlugin,
  type PluginPanelContribution,
} from "../plugins";
import {
  Badge,
  Button,
  Icon,
  IconButton,
  Menu,
  MenuItem,
  StatusPill,
  Surface,
  type RichEditorRef,
} from "../ui";
import { AgentTimeline } from "../components/AgentTimeline";
import { ArchivedAgentCallout } from "../components/ArchivedAgents";
import { PaneFindBar } from "../components/PaneFindBar";
import { ParentAgentPill } from "../components/ParentAgent";
import {
  PermissionApprovalCard,
  type PermissionRequestDto,
} from "../timeline/PermissionApprovalCard";
import { QuestionStepCard } from "../timeline/QuestionStepCard";
import type { ParsedTimelineLink } from "../timeline/workspace_link_parser";
import { createPermissionQuestionController } from "./permission_question_controller";
import {
  createRewindForkController,
  type ForkResultEvent,
} from "./rewind_fork_controller";
import { createSessionTracksController } from "./session_tracks_controller";
import { createTimelineStreamController } from "./timeline_stream_controller";

export type { ForkResultEvent };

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

/**
 * Live streaming Agent session panel orchestrating:
 * - `timeline_stream_controller`: reduced timeline stream, pagination, gap resync & `pane-find`
 * - `session_tracks_controller`: Queue, Subagents, Tasks, and Heartbeat tracks
 * - `permission_question_controller`: ordered approval & multi-step question cards
 * - `rewind_fork_controller`: turn/user Rewind with `unknown` recovery & Fork actions
 * - Provider record hydration, in-session switching, and `RichComposer` wiring
 */
export function AgentSessionPane(props: AgentSessionPaneProps): JSX.Element {
  const initialHost = HostRuntime.listHosts().find((h) => h.hostId === props.hostId);
  const connected = signal(initialHost?.state === "connected");
  const statusBanner = signal<string | null>(null);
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
  const inlineAgentPluginPanel = signal<{ pluginId: string; panelId: string } | null>(null);

  let composerHandleRef: RichComposerHandle | null = null;
  let activeApi: HostApi | null = null;
  const apiReady = signal(false);
  let disposed = false;

  const tracks = createSessionTracksController({
    getAgentId: () => props.agentId,
    getApi: () => activeApi,
    isDisposed: () => disposed,
    setStatusBanner: (msg) => statusBanner.set(msg),
  });

  const permissions = createPermissionQuestionController({
    getAgentId: () => props.agentId,
    getApi: () => activeApi,
    setStatusBanner: (msg) => statusBanner.set(msg),
  });

  let fetchPendingPermissions = async (): Promise<void> => {};

  const stream = createTimelineStreamController({
    getAgentId: () => props.agentId,
    getInitialProvider: () => props.initialProvider,
    getApi: () => activeApi,
    isDisposed: () => disposed,
    setStatusBanner: (msg) => statusBanner.set(msg),
    onHydrateTracksFromTimeline: (rows) => tracks.hydrateTasksFromTimeline(rows),
    onRefreshPermissions: () => fetchPendingPermissions(),
  });

  const rewindFork = createRewindForkController({
    getAgentId: () => props.agentId,
    getTitle: () => props.title,
    isReadOnly: () => Boolean(props.readOnly),
    getApi: () => activeApi,
    getEpoch: () => stream.epoch(),
    isDisposed: () => disposed,
    runGapResync: () => stream.runGapResync(),
    setStatusBanner: (msg) => statusBanner.set(msg),
    setComposerText: (text) => composerHandleRef?.setText(text),
    onForkAgent: (ev) => props.onForkAgent?.(ev),
  });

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

  fetchPendingPermissions = async (): Promise<void> => {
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
          permissions.pendingPermissions.set(resp.payload.pendingPermissions);
        }
        const rec = resp?.payload?.agent;
        if (rec) {
          archivedAt.set(
            typeof rec.archivedAt === "string" && rec.archivedAt ? rec.archivedAt : null,
          );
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
                const pAgent = (
                  parentResp as {
                    payload?: { agent?: { title?: string | null; status?: string } };
                  }
                )?.payload?.agent;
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
          if (rec.lastUsage) {
            stream.applyUsageMetrics(rec.lastUsage);
          }
        }
        tracks.hydrateTasksFromAgentRecord(resp);
      }
    } catch {
      // Ignore transient permission hydrate failures.
    }
  };

  const applyStagedProviderSwitchIfNeeded = async (): Promise<void> => {
    const sw = stagedSwitch();
    if (!sw || !activeApi) return;
    const activeTurnBehavior =
      stream.isRunning() && defaultSendBehavior() === "interrupt" ? "interrupt" : "reject";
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

  const openRealtimeVoicePanel = (): void => {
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
    const removeOptimistic =
      text.trim().length > 0
        ? stream.insertOptimisticUserMessage(text, clientMessageId, hydratedProvider())
        : null;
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
        removeOptimistic?.();
      }
      await tracks.refreshQueue();
      stream.scrollToEnd();
      return res;
    } catch (err) {
      removeOptimistic?.();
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
    await tracks.refreshQueue();
    return res;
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
        stream.isRunning.set(false);
        stream.activeTurnId.set(null);
        permissions.clearAll();
        composerError.set(null);
        tracks.queueHeld.set(true);
        if (retracted.length > 0) {
          tracks.retractedSteerTexts.set(retracted);
        }
      });
      await tracks.refreshQueue();
    } catch (err) {
      if (!disposed) {
        const msg = err instanceof Error ? err.message : String(err);
        composerError.set(msg);
        statusBanner.set(`${t("agentStream.abortFailed")}: ${msg}`);
      }
    }
  };

  const handleRetryFromError = (): void => {
    if (props.readOnly || !activeApi || stream.isRunning()) return;
    composerError.set(null);
    statusBanner.set(null);
    const lastPrompt = stream.sentMessages()[0];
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
    void stream.runGapResync();
  };

  // Register `mod+f` pane-find AND `escape` interrupt (when no overlay is open and turn is running).
  effect(() => {
    const unregisterFind = commandBus.registerCommand({
      id: COMMAND_IDS.paneFind,
      label: () => t("timelineActions.findOpenLabel"),
      shortcut: "mod+f",
      when: GLOBAL_NON_OVERLAY_WHEN,
      run: () => {
        stream.findOpen.set(true);
      },
    });
    const unregisterInterrupt = commandBus.registerCommand({
      id: COMMAND_IDS.agentInterrupt,
      label: () => t("composer.stop"),
      shortcut: "escape",
      when: GLOBAL_NON_OVERLAY_WHEN,
      showInPalette: false,
      disabled: () => props.readOnly === true || !stream.isRunning(),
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
          stream.isRunning.set(nextStatus === "running" || nextStatus === "initializing");
          if (nextStatus !== "running" && nextStatus !== "initializing") {
            stream.activeTurnId.set(null);
          }
          if (nextStatus === "error" || nextStatus === "closed") {
            permissions.clearAll();
          }
        });
        return;
      }
      const pid = payload.permissionId ?? payload.requestId;
      if (
        (evt.type === "agent_permission_request" || evt.type === "permission_requested") &&
        payload.request
      ) {
        permissions.enqueueRequest(payload.request);
      } else if (
        (evt.type === "agent_permission_resolved" || evt.type === "permission_resolved") &&
        pid
      ) {
        permissions.resolveRequest(pid, payload.autoDeniedForSteer);
      } else if (evt.type === "agent.queue.sync.update") {
        if (typeof payload.meta?.held === "boolean") {
          tracks.queueHeld.set(payload.meta.held);
        }
        void tracks.refreshQueue();
      } else if (evt.type === "agent.provider_subagents.update") {
        void tracks.refreshSubagents();
      } else if (evt.type === "agent_stream" && payload.event) {
        const streamEv = payload.event;
        const evTag = streamEv.type ?? streamEv.kind;
        if (evTag === "tasks_updated") {
          tracks.applyTasksUpdatedEvent(streamEv.items);
        } else if (
          evTag === "turn_completed" ||
          evTag === "turn_failed" ||
          evTag === "turn_canceled"
        ) {
          if (!streamEv.nextTurnPending) {
            batch(() => {
              stream.isRunning.set(false);
              stream.activeTurnId.set(null);
            });
          }
          if (
            (evTag === "turn_failed" || typeof streamEv.error === "string") &&
            typeof streamEv.error === "string" &&
            streamEv.error.trim().length > 0
          ) {
            batch(() => {
              permissions.clearAll();
              composerError.set(streamEv.error ?? null);
            });
          }
          if (streamEv.usage) {
            stream.applyUsageMetrics(streamEv.usage);
          }
          if (
            evTag === "turn_completed" &&
            Array.isArray(streamEv.retractedSteerTexts) &&
            streamEv.retractedSteerTexts.length > 0
          ) {
            const texts = extractRetractedSteerTexts({ payload: streamEv });
            if (texts.length > 0) {
              tracks.retractedSteerTexts.set(texts);
            }
          }
          void tracks.refreshQueue();
          void tracks.refreshSubagents();
          if (tracks.heartbeats().length > 0) {
            void tracks.refreshHeartbeats();
          }
        } else if (evTag === "heartbeat_triggered") {
          void tracks.refreshHeartbeats();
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
          stream.applyUsageMetrics(streamEv.usage);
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
            void stream.runGapResync();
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
        stopTimeline = activeApi.subscribeTimelineReduced(agentId, 24, (tb) => {
          stream.applyBatch(tb);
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
            await stream.fetchAndApply("replace", {
              direction: "tail",
              wholeTurns: true,
              limit: 40,
            });
            await Promise.all([
              fetchPendingPermissions(),
              tracks.refreshQueue(),
              tracks.refreshSubagents(),
              tracks.refreshHeartbeats(),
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
      {/* Compact session header (hidden when hosted inside WorkspaceScreen tab bar) */}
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
                tone={connected() ? (stream.isRunning() ? "info" : "success") : "warning"}
                dot
              >
                {!connected()
                  ? t("shell.sidebar.disconnected")
                  : stream.isRunning()
                    ? t("timeline.running")
                    : t("timeline.idle")}
              </StatusPill>
            )}
            {props.readOnly ? (
              <Badge testID="agent-session-readonly-badge" variant="secondary" size="sm">
                {t("timelineActions.readOnlySubagentBadge")}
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
                onPress={openRealtimeVoicePanel}
              />
            )}
            <IconButton
              testID="agent-session-find-btn"
              icon="search"
              size="sm"
              variant="ghost"
              accessibilityLabel={t("timelineActions.findOpenLabel")}
              onPress={() => {
                stream.findOpen.update((v) => !v);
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
              onPress={() => void stream.runGapResync()}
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
        stream.findOpen() ? (
          <PaneFindBar
            query={stream.findQuery()}
            totalMatches={stream.findResult()?.totalMatches ?? 0}
            activeIndex={stream.findResult()?.activeIndex ?? null}
            limitNote={stream.findResult()?.note}
            onQueryChange={(value) => {
              stream.findQuery.set(value);
              void stream.runPaneFind(value, 0);
            }}
            onPrev={() => {
              const current = stream.findResult();
              if (!current || current.totalMatches <= 0) return;
              const prevIdx = (current.activeIndex ?? 0) - 1;
              void stream.runPaneFind(stream.findQuery(), prevIdx);
            }}
            onNext={() => {
              const current = stream.findResult();
              if (!current || current.totalMatches <= 0) return;
              const nextIdx = (current.activeIndex ?? 0) + 1;
              void stream.runPaneFind(stream.findQuery(), nextIdx);
            }}
            onClose={() => {
              stream.findOpen.set(false);
              stream.findQuery.set("");
              stream.findResult.set(null);
            }}
          />
        ) : null
      }

      {/* Post-restart / disconnect unsettled Rewind `unknown` recovery guidance */}
      {() => {
        const detail = rewindFork.rewindUnknownDetail();
        if (!detail) return null;
        return (
          <Surface
            testID="rewind-unknown-recovery-banner"
            variant="card"
            class="gap-2 border-b border-warning/60 bg-muted px-3 py-2"
          >
            <Text role="header" class="text-xs font-semibold text-foreground">
              {t("timelineActions.rewindUnknownTitle")}
            </Text>
            <Text class="text-xs text-muted-foreground">
              {t("timelineActions.rewindUnknownGuidance")}
            </Text>
            <View class="flex-row items-center gap-2">
              <Button
                testID="rewind-unknown-resync-btn"
                variant="outline"
                size="sm"
                onPress={() => {
                  rewindFork.rewindUnknownDetail.set(null);
                  void stream.runGapResync();
                }}
              >
                {t("timelineActions.rewindUnknownResync")}
              </Button>
              <Button
                testID="rewind-unknown-dismiss-btn"
                variant="ghost"
                size="sm"
                onPress={() => rewindFork.rewindUnknownDetail.set(null)}
              >
                {t("timelineActions.rewindUnknownDismiss")}
              </Button>
            </View>
          </Surface>
        );
      }}

      {/* Fork result feedback bar */}
      {() => {
        const notice = rewindFork.lastForkNotice();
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
              onPress={() => rewindFork.lastForkNotice.set(null)}
            />
          </View>
        );
      }}

      <AgentTimeline
        items={stream.renderedTimelineItems()}
        hostId={props.hostId}
        workspaceId={props.workspaceId}
        agentId={props.agentId}
        isRunning={stream.isRunning()}
        activeTurnId={stream.activeTurnId()}
        hasOlder={stream.hasOlder()}
        loadingOlder={stream.loadingOlder()}
        providerId={props.initialProvider}
        gapResyncing={stream.gapResyncing()}
        statusBanner={statusBanner()}
        inputTokens={stream.inputTokens()}
        outputTokens={stream.outputTokens()}
        reducedMotion={props.reducedMotion}
        readOnly={props.readOnly}
        findMatches={stream.findResult()?.matches}
        activeFindIndex={stream.findResult()?.activeIndex}
        listRef={stream.setListRef}
        onDisplayEntriesChange={stream.setDisplayEntries}
        onLoadOlder={() => void stream.loadOlderTurns()}
        onRequestRewind={(summary) => void rewindFork.handleRequestRewind(summary)}
        onRequestUserRewind={(input) => void rewindFork.handleUserRewind(input)}
        onRetry={props.readOnly ? undefined : handleRetryFromError}
        onFork={(summary, target) => void rewindFork.handleFork(summary, target)}
        onWorkspaceLinkJump={props.onWorkspaceLinkJump}
        bottomSlot={(() => {
          const pending = permissions.pendingPermissions();
          if (pending.length === 0) return null;
          return (
            <View testID="pending-approvals-tray" class="gap-2 pb-4 pt-2">
              {pending.map((req) =>
                req.isQuestion ? (
                  <QuestionStepCard
                    request={req}
                    busy={permissions.permissionBusy()}
                    onSubmitAnswers={(pid, answers) =>
                      void permissions.handleQuestionSubmit(pid, answers)
                    }
                    onCancelAll={(pid) => void permissions.handleQuestionCancelAll(pid)}
                  />
                ) : (
                  <PermissionApprovalCard
                    request={req}
                    busy={permissions.permissionBusy()}
                    onSelectOption={(pid, oid) =>
                      void permissions.handlePermissionOption(pid, oid)
                    }
                    onCancel={(pid) => void permissions.handlePermissionCancel(pid)}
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
              contextInputTokens={stream.inputTokens()}
              contextOutputTokens={stream.outputTokens()}
              contextMaxTokens={stream.contextMaxTokens()}
              diffStats={props.diffStats}
              onOpenChanges={props.onOpenChanges}
              compact={props.hideHeader}
              connected={connected()}
              isRunning={stream.isRunning()}
              queueItems={tracks.queueItems()}
              queueHeld={tracks.queueHeld()}
              onEditQueueItem={tracks.handleEditQueueItem}
              onReorderQueueItem={tracks.handleReorderQueueItem}
              onPromoteQueueItem={tracks.handlePromoteQueueItem}
              onWithdrawQueueItem={tracks.handleWithdrawQueueItem}
              onResumeQueue={tracks.handleResumeQueue}
              subagents={tracks.subagents()}
              onOpenSubagentDesktop={props.onOpenSubagentDesktop}
              onOpenSubagentMobile={props.onOpenSubagentMobile}
              tasks={tracks.tasks()}
              heartbeats={tracks.heartbeats()}
              onCreateHeartbeat={tracks.handleCreateHeartbeat}
              onUpdateHeartbeat={tracks.handleUpdateHeartbeat}
              onDeleteHeartbeat={tracks.handleDeleteHeartbeat}
              onTriggerHeartbeat={tracks.handleTriggerHeartbeat}
              onRefreshHeartbeats={tracks.refreshHeartbeats}
              pendingPermissionCount={
                permissions.pendingPermissions().filter((p) => !p.isQuestion).length
              }
              retractedSteerTexts={tracks.retractedSteerTexts()}
              onDismissRetractedSteers={() => tracks.retractedSteerTexts.set([])}
              supportsSteerOverride={props.supportsSteerOverride}
              onSend={handleSend}
              onSteer={handleSteer}
              onStop={handleStop}
              onOpenVoiceMode={openRealtimeVoicePanel}
              onOptionsChange={handleOptionsChange}
              sentMessages={stream.sentMessages()}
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
