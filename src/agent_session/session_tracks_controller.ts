import { batch, signal } from "nsh";
import { t } from "nsh/i18n";
import type { HostApi, ScheduleRecordDto, TimelineItemDto } from "lyrel-native";
import {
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
  type HeartbeatDraftInput,
  type HeartbeatDto,
  type QueueItemDto,
  type SubagentTrackItem,
  type TaskTrackItemDto,
} from "../composer";

export interface SessionTracksControllerOptions {
  getAgentId: () => string;
  getApi: () => HostApi | null;
  isDisposed: () => boolean;
  setStatusBanner: (msg: string | null) => void;
}

function isUnsupportedMethodError(err: unknown): boolean {
  const msg = String(err).toLowerCase();
  return (
    msg.includes("unknown") ||
    msg.includes("unsupported") ||
    msg.includes("not found") ||
    msg.includes("not implemented") ||
    msg.includes("unrecognized") ||
    msg.includes("invalid_request")
  );
}

/**
 * Coordinates the 4 bottom Composer tracks for an `AgentSessionPane`:
 * Queue track, Subagents track, Tasks track, and Heartbeat (with schedule fallback).
 */
export function createSessionTracksController(opts: SessionTracksControllerOptions) {
  const queueItems = signal<QueueItemDto[]>([]);
  const queueHeld = signal(false);
  const subagents = signal<SubagentTrackItem[]>([]);
  const tasks = signal<TaskTrackItemDto[]>([]);
  const heartbeats = signal<HeartbeatDto[]>([]);
  const retractedSteerTexts = signal<string[]>([]);

  let useScheduleBackedHeartbeats = false;
  let scheduleBackedHeartbeatIds = new Set<string>();
  let heartbeatSeq = 0;

  const scheduleToHeartbeatDto = (s: ScheduleRecordDto): HeartbeatDto => ({
    id: s.id,
    agentId: s.targetAgentId ?? opts.getAgentId(),
    label: s.name?.trim() || t("composerTracks.heartbeatDefaultLabel"),
    cron: s.cronExpression ?? "",
    prompt: s.prompt,
    enabled: s.status === "active",
    lastTriggeredAt: s.lastRunAt ?? null,
    triggerCount: s.runCount ?? 0,
  });

  const refreshQueue = async (): Promise<void> => {
    const api = opts.getApi();
    if (!api || opts.isDisposed()) return;
    const agentId = opts.getAgentId();
    try {
      const resp = await api.queueOperation(agentId, "list", {});
      if (opts.isDisposed()) return;
      const parsed = parseQueueListResponse(resp);
      batch(() => {
        queueItems.set(parsed.items);
        queueHeld.set(parsed.held);
      });
    } catch {
      try {
        const syncResp = await api.queueOperation(agentId, "sync", {});
        if (opts.isDisposed()) return;
        const parsed = parseQueueSyncResponse(syncResp, agentId);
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
    const api = opts.getApi();
    if (!api || opts.isDisposed()) return;
    const agentId = opts.getAgentId();
    try {
      const [sessionsResp, agentsResp] = await Promise.all([
        api.listSubagents(agentId).catch(() => null),
        api.listAgents(true, false).catch(() => null),
      ]);
      if (opts.isDisposed()) return;
      const childSessions = sessionsResp ? parseSubagentListResponse(sessionsResp) : [];
      const childAgents = agentsResp ? parseChildAgentsForParent(agentsResp, agentId) : [];
      subagents.set(filterVisibleSubagents(mergeSubagents(childSessions, childAgents)));
    } catch {
      // Ignore transient subagent hydrate failures.
    }
  };

  const refreshHeartbeats = async (): Promise<void> => {
    const api = opts.getApi();
    if (!api || opts.isDisposed()) return;
    const agentId = opts.getAgentId();
    const seq = ++heartbeatSeq;

    const loadScheduleHeartbeats = async (): Promise<HeartbeatDto[]> => {
      const list = await api.listSchedules();
      return list.schedules
        .filter(
          (s) =>
            s.targetKind === "existing_agent" &&
            s.targetAgentId === agentId &&
            s.status !== "completed",
        )
        .map(scheduleToHeartbeatDto);
    };

    let nativeItems: HeartbeatDto[] = [];
    if (!useScheduleBackedHeartbeats) {
      try {
        const resp = await api.manageHeartbeat(agentId, "list", {});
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

    if (opts.isDisposed() || seq !== heartbeatSeq) return;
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

  const hydrateTasksFromTimeline = (rows: readonly TimelineItemDto[]): void => {
    if (tasks().length > 0) return;
    const fromTodo = parseTasksFromTimelineItems(rows);
    if (fromTodo.length > 0) {
      tasks.set(fromTodo);
    }
  };

  const hydrateTasksFromAgentRecord = (resp: unknown): void => {
    const agentTasks = parseTasksFromAgentRecord(resp);
    if (agentTasks.length > 0) {
      tasks.set(agentTasks);
    }
  };

  const applyTasksUpdatedEvent = (rawItems: unknown[] | undefined): void => {
    const nextTasks = parseTaskItemsArray(rawItems);
    if (nextTasks.length > 0) {
      tasks.set(nextTasks);
    }
  };

  const handleEditQueueItem = async (itemId: string, nextText: string): Promise<void> => {
    const api = opts.getApi();
    if (!api) return;
    const resp = await api.queueOperation(opts.getAgentId(), "edit", {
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
    const api = opts.getApi();
    if (!api) return;
    const resp = await api.queueOperation(opts.getAgentId(), "reorder", {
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
    const api = opts.getApi();
    if (!api) return;
    await api.queueOperation(opts.getAgentId(), "promote", { itemId });
    await refreshQueue();
  };

  const handleWithdrawQueueItem = async (itemId: string): Promise<void> => {
    const api = opts.getApi();
    if (!api) return;
    await api.queueOperation(opts.getAgentId(), "withdraw", { itemId });
    await refreshQueue();
  };

  const handleResumeQueue = async (): Promise<void> => {
    const api = opts.getApi();
    if (!api) return;
    const resp = await api.queueOperation(opts.getAgentId(), "resume", {});
    const parsed = parseQueueListResponse(resp);
    batch(() => {
      queueItems.set(parsed.items);
      queueHeld.set(parsed.held);
    });
  };

  const handleCreateHeartbeat = async (input: HeartbeatDraftInput): Promise<void> => {
    const api = opts.getApi();
    if (!api) return;
    const agentId = opts.getAgentId();
    heartbeatSeq += 1;
    const createViaSchedule = async () => {
      const created = await api.createSchedule({
        name: input.label,
        prompt: input.prompt,
        cadenceKind: "cron",
        cronExpression: input.cron,
        targetKind: "existing_agent",
        targetAgentId: agentId,
      });
      if (!input.enabled && created.scheduleId) {
        await api.pauseSchedule(created.scheduleId);
      }
    };
    if (useScheduleBackedHeartbeats) {
      await createViaSchedule();
    } else {
      try {
        await api.manageHeartbeat(agentId, "create", {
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
    const api = opts.getApi();
    if (!api) return;
    const agentId = opts.getAgentId();
    heartbeatSeq += 1;
    const updateViaSchedule = async () => {
      await api.updateSchedule({
        scheduleId: heartbeatId,
        name: patch.label,
        prompt: patch.prompt,
        cadenceKind: patch.cron !== undefined ? "cron" : undefined,
        cronExpression: patch.cron,
      });
      if (patch.enabled === true) {
        await api.resumeSchedule(heartbeatId);
      } else if (patch.enabled === false) {
        await api.pauseSchedule(heartbeatId);
      }
    };
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await updateViaSchedule();
    } else {
      try {
        await api.manageHeartbeat(agentId, "update", {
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
    const api = opts.getApi();
    if (!api) return;
    heartbeatSeq += 1;
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await api.deleteSchedule(heartbeatId);
    } else {
      try {
        await api.manageHeartbeat(opts.getAgentId(), "delete", { heartbeatId });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await api.deleteSchedule(heartbeatId);
      }
    }
    await refreshHeartbeats();
  };

  const handleTriggerHeartbeat = async (heartbeatId: string): Promise<void> => {
    const api = opts.getApi();
    if (!api) return;
    heartbeatSeq += 1;
    const target = heartbeats().find((h) => h.id === heartbeatId);
    if (useScheduleBackedHeartbeats || scheduleBackedHeartbeatIds.has(heartbeatId)) {
      await api.runScheduleOnce(heartbeatId);
    } else {
      try {
        await api.manageHeartbeat(opts.getAgentId(), "trigger", { heartbeatId });
      } catch (err) {
        if (!isUnsupportedMethodError(err)) throw err;
        useScheduleBackedHeartbeats = true;
        await api.runScheduleOnce(heartbeatId);
      }
    }
    await refreshHeartbeats();
    if (target) {
      opts.setStatusBanner(t("composerTracks.heartbeatTriggeredNotice", { label: target.label }));
    }
  };

  return {
    queueItems,
    queueHeld,
    subagents,
    tasks,
    heartbeats,
    retractedSteerTexts,
    refreshQueue,
    refreshSubagents,
    refreshHeartbeats,
    hydrateTasksFromTimeline,
    hydrateTasksFromAgentRecord,
    applyTasksUpdatedEvent,
    handleEditQueueItem,
    handleReorderQueueItem,
    handlePromoteQueueItem,
    handleWithdrawQueueItem,
    handleResumeQueue,
    handleCreateHeartbeat,
    handleUpdateHeartbeat,
    handleDeleteHeartbeat,
    handleTriggerHeartbeat,
  };
}
