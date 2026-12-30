/**
 * Pure domain helpers for Slice 1 Ticket 11:
 * - **Queue track** parsing, filtering, and `held` state calculation
 * - **Subagents track** merging and strict **Background agent** exclusion
 * - **Tasks track** extraction (from `AgentRecord` and `todo` timeline items) and progress summary
 * - **Heartbeat** parsing and validation (strictly scoped to the active Agent session)
 * - Running-turn **Steer** permission-block detection, response parsing, and retracted steer refill
 */

import type { ComposerAttachment } from "./attachments";
import type { DraftOptionSelection } from "./draft_options";

export interface QueueItemDraft {
  readonly text: string;
  readonly attachments?: readonly ComposerAttachment[];
  readonly options?: DraftOptionSelection;
}

export interface QueueItemDto {
  readonly id: string;
  readonly recipientId: string;
  readonly seq: number;
  readonly text: string;
  readonly held: boolean;
  readonly state: string;
  readonly enqueuedAt?: string;
  readonly urgency?: string | null;
  readonly deliveryStatus?: string | null;
  /** Optional client draft snapshot preserved by queue-aware hosts. */
  readonly draft?: QueueItemDraft;
}

export interface QueueTrackState {
  readonly items: QueueItemDto[];
  readonly held: boolean;
}

export interface SubagentTrackItem {
  readonly id: string;
  readonly title: string;
  readonly kind: "child_session" | "child_agent";
  readonly readOnly: boolean;
  readonly background: boolean;
  readonly retired: boolean;
  readonly status?: string;
  readonly activeCount?: number;
  readonly summary?: string;
}

export type TaskStatus = "pending" | "in_progress" | "completed" | "failed" | "cancelled";

export interface TaskTrackItemDto {
  readonly id: string;
  readonly title: string;
  readonly status: TaskStatus;
  readonly detail?: string | null;
}

export interface TaskTrackSummary {
  readonly total: number;
  readonly completed: number;
  readonly inProgress: number;
  readonly pending: number;
  readonly failed: number;
  readonly cancelled: number;
  readonly progressPercent: number;
}

export interface HeartbeatDto {
  readonly id: string;
  readonly agentId: string;
  readonly label: string;
  readonly cron: string;
  readonly prompt: string;
  readonly enabled: boolean;
  readonly createdAt?: string;
  readonly updatedAt?: string;
  readonly lastTriggeredAt?: string | null;
  readonly triggerCount: number;
}

export interface HeartbeatValidationResult {
  readonly ok: boolean;
  readonly field?: "cron" | "prompt";
}

export type ParsedSteerOutcome =
  | {
    readonly kind: "accepted";
    readonly turnId: string;
    readonly deniedBlockingPermission: boolean;
  }
  | {
    readonly kind: "queued";
    readonly item?: QueueItemDto;
  }
  | {
    readonly kind: "started";
    readonly turnId?: string;
  }
  | {
    readonly kind: "unavailable";
    readonly reason: string;
  }
  | {
    readonly kind: "failed";
    readonly reason: string;
  };

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function parseOneQueueItem(raw: unknown, fallbackAgentId = ""): QueueItemDto | null {
  if (!isRecord(raw)) return null;
  const id = typeof raw.id === "string" ? raw.id : "";
  if (!id) return null;
  const recipientId = typeof raw.recipientId === "string" ? raw.recipientId : fallbackAgentId;
  const seq = typeof raw.seq === "number" && Number.isFinite(raw.seq) ? raw.seq : 0;
  const text = typeof raw.text === "string" ? raw.text : "";
  const held = Boolean(raw.held);
  const state = typeof raw.state === "string" ? raw.state : "queued";
  const rawDraft = isRecord(raw.draft) ? raw.draft : null;
  const draft = rawDraft && typeof rawDraft.text === "string"
    ? {
      text: rawDraft.text,
      attachments: Array.isArray(rawDraft.attachments)
        ? rawDraft.attachments as ComposerAttachment[]
        : undefined,
      options: isRecord(rawDraft.options)
        ? rawDraft.options as unknown as DraftOptionSelection
        : undefined,
    }
    : undefined;
  return {
    id,
    recipientId,
    seq,
    text,
    held,
    state,
    enqueuedAt: typeof raw.enqueuedAt === "string" ? raw.enqueuedAt : undefined,
    urgency: typeof raw.urgency === "string" ? raw.urgency : null,
    deliveryStatus: typeof raw.deliveryStatus === "string" ? raw.deliveryStatus : null,
    draft,
  };
}

/**
 * Parses `lyrel.queue.{list,edit,reorder,resume}.response` payloads into ordered
 * queue items and authoritative `held` state.
 */
export function parseQueueListResponse(raw: unknown): QueueTrackState {
  if (!isRecord(raw)) return { items: [], held: false };
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const agentId = typeof payload.agentId === "string" ? payload.agentId : "";
  const arr = Array.isArray(payload.items) ? payload.items : [];
  const items = arr
    .map((item) => parseOneQueueItem(item, agentId))
    .filter((item): item is QueueItemDto => item !== null)
    .sort((a, b) => a.seq - b.seq);
  const explicitHeld = typeof payload.held === "boolean" ? payload.held : null;
  const held = explicitHeld !== null ? explicitHeld : items.some((m) => m.held);
  return { items, held };
}

/**
 * Parses `agent.queue.sync.response` snapshot payloads, filtering items strictly to
 * `agentId` (the daemon's sync collection spans all recipients).
 */
export function parseQueueSyncResponse(raw: unknown, agentId: string): QueueTrackState {
  if (!isRecord(raw)) return { items: [], held: false };
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const snapshot = isRecord(payload.snapshot) ? payload.snapshot : null;
  if (!snapshot) return { items: [], held: false };
  const rawItems = Array.isArray(snapshot.items) ? snapshot.items : [];
  const items: QueueItemDto[] = [];
  for (const entry of rawItems) {
    const val = isRecord(entry) && "value" in entry ? entry.value : entry;
    const parsed = parseOneQueueItem(val);
    if (parsed && parsed.recipientId === agentId) {
      items.push(parsed);
    }
  }
  items.sort((a, b) => a.seq - b.seq);
  const metaHeld = isRecord(snapshot.meta) && snapshot.meta.held === true;
  const held = items.length > 0 ? items.some((m) => m.held) : metaHeld;
  return { items, held };
}

/**
 * Parses `agent.provider_subagents.list.response` into `SubagentTrackItem[]`.
 * Preserves the `background` flag so [`filterVisibleSubagents`] can strictly exclude them.
 */
export function parseSubagentListResponse(raw: unknown): SubagentTrackItem[] {
  if (!isRecord(raw)) return [];
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const list = Array.isArray(payload.subagents) ? payload.subagents : [];
  const out: SubagentTrackItem[] = [];
  for (const entry of list) {
    if (!isRecord(entry)) continue;
    const id = typeof entry.subagentId === "string" ? entry.subagentId : "";
    if (!id) continue;
    const desc = isRecord(entry.descriptor) ? entry.descriptor : {};
    const title =
      typeof desc.title === "string" && desc.title.trim().length > 0
        ? desc.title.trim()
        : id;
    const background = entry.background === true || desc.background === true;
    const readOnly = desc.readOnly !== false;
    const activeCount =
      typeof entry.activeCount === "number" && Number.isFinite(entry.activeCount)
        ? entry.activeCount
        : undefined;
    out.push({
      id,
      title,
      kind: "child_session",
      readOnly,
      background,
      retired: entry.retired === true,
      activeCount,
      summary: typeof desc.summary === "string" ? desc.summary : undefined,
    });
  }
  return out;
}

/**
 * Extracts child agents linked to `parentAgentId` from `fetch_agents_response`.
 * Preserves `background` so [`filterVisibleSubagents`] enforces strict exclusion.
 */
export function parseChildAgentsForParent(
  raw: unknown,
  parentAgentId: string,
): SubagentTrackItem[] {
  if (!isRecord(raw) || !parentAgentId) return [];
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const entries = Array.isArray(payload.entries)
    ? payload.entries
    : Array.isArray(payload.agents)
      ? payload.agents
      : [];
  const out: SubagentTrackItem[] = [];
  for (const entry of entries) {
    if (!isRecord(entry)) continue;
    if (entry.parentAgentId !== parentAgentId) continue;
    const id = typeof entry.id === "string" ? entry.id : "";
    if (!id) continue;
    const title =
      typeof entry.title === "string" && entry.title.trim().length > 0
        ? entry.title.trim()
        : id;
    out.push({
      id,
      title,
      kind: "child_agent",
      readOnly: false,
      background: entry.background === true,
      retired: entry.status === "closed" || typeof entry.archivedAt === "string",
      status: typeof entry.status === "string" ? entry.status : undefined,
    });
  }
  return out;
}

/** Deduplicates provider `child_session` scopes and child agent records by ID. */
export function mergeSubagents(
  childSessions: readonly SubagentTrackItem[],
  childAgents: readonly SubagentTrackItem[],
): SubagentTrackItem[] {
  const seen = new Set<string>();
  const out: SubagentTrackItem[] = [];
  for (const item of [...childSessions, ...childAgents]) {
    if (seen.has(item.id)) continue;
    seen.add(item.id);
    out.push(item);
  }
  return out;
}

/**
 * **Red line**: strictly hides any **Background agent** (`background === true`)
 * from **Subagents track**.
 */
export function filterVisibleSubagents(
  items: readonly SubagentTrackItem[],
): SubagentTrackItem[] {
  return items.filter((item) => !item.background);
}

function normalizeTaskStatus(raw: unknown): TaskStatus {
  switch (raw) {
    case "completed":
    case "done":
      return "completed";
    case "in_progress":
    case "inProgress":
    case "running":
      return "in_progress";
    case "failed":
    case "error":
      return "failed";
    case "cancelled":
    case "canceled":
      return "cancelled";
    default:
      return "pending";
  }
}

/** Parses structured task items from any raw array (daemon `agent.tasks` or `todo` timeline item). */
export function parseTaskItemsArray(raw: unknown): TaskTrackItemDto[] {
  if (!Array.isArray(raw)) return [];
  const out: TaskTrackItemDto[] = [];
  for (let i = 0; i < raw.length; i++) {
    const entry = raw[i];
    if (!isRecord(entry)) continue;
    const title =
      typeof entry.title === "string" && entry.title.trim().length > 0
        ? entry.title.trim()
        : typeof entry.content === "string" && entry.content.trim().length > 0
          ? entry.content.trim()
          : "";
    if (!title) continue;
    const id = typeof entry.id === "string" && entry.id.length > 0 ? entry.id : `task-${i + 1}`;
    out.push({
      id,
      title,
      status: normalizeTaskStatus(entry.status),
      detail: typeof entry.detail === "string" ? entry.detail : null,
    });
  }
  return out;
}

/** Extracts persisted structured tasks from a `fetch_agent_response` payload. */
export function parseTasksFromAgentRecord(raw: unknown): TaskTrackItemDto[] {
  if (!isRecord(raw)) return [];
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const agent = isRecord(payload.agent) ? payload.agent : payload;
  return parseTaskItemsArray(agent.tasks);
}

/** Extracts the latest structured task checklist from loaded timeline rows (`itemType === "todo"`). */
export function parseTasksFromTimelineItems(
  rows: readonly { readonly itemType?: string; readonly item?: unknown }[],
): TaskTrackItemDto[] {
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (!row) continue;
    const item = isRecord(row.item) ? row.item : null;
    if (row.itemType === "todo" || item?.type === "todo") {
      const parsed = parseTaskItemsArray(item?.items);
      if (parsed.length > 0) return parsed;
    }
  }
  return [];
}

/** Summarizes task status counts and integer completion percentage (`0..100`). */
export function summarizeTasks(items: readonly TaskTrackItemDto[]): TaskTrackSummary {
  let completed = 0;
  let inProgress = 0;
  let pending = 0;
  let failed = 0;
  let cancelled = 0;
  for (const item of items) {
    switch (item.status) {
      case "completed":
        completed++;
        break;
      case "in_progress":
        inProgress++;
        break;
      case "failed":
        failed++;
        break;
      case "cancelled":
        cancelled++;
        break;
      default:
        pending++;
        break;
    }
  }
  const total = items.length;
  const progressPercent = total > 0 ? Math.round((completed / total) * 100) : 0;
  return {
    total,
    completed,
    inProgress,
    pending,
    failed,
    cancelled,
    progressPercent,
  };
}

function parseOneHeartbeat(raw: unknown): HeartbeatDto | null {
  if (!isRecord(raw)) return null;
  const id = typeof raw.id === "string" ? raw.id : "";
  if (!id) return null;
  return {
    id,
    agentId: typeof raw.agentId === "string" ? raw.agentId : "",
    label: typeof raw.label === "string" && raw.label.trim().length > 0 ? raw.label.trim() : "Heartbeat",
    cron: typeof raw.cron === "string" ? raw.cron : "",
    prompt: typeof raw.prompt === "string" ? raw.prompt : "",
    enabled: raw.enabled !== false,
    createdAt: typeof raw.createdAt === "string" ? raw.createdAt : undefined,
    updatedAt: typeof raw.updatedAt === "string" ? raw.updatedAt : undefined,
    lastTriggeredAt: typeof raw.lastTriggeredAt === "string" ? raw.lastTriggeredAt : null,
    triggerCount:
      typeof raw.triggerCount === "number" && Number.isFinite(raw.triggerCount)
        ? raw.triggerCount
        : 0,
  };
}

/** Parses `lyrel.heartbeat.list.response` payloads. */
export function parseHeartbeatListResponse(raw: unknown): HeartbeatDto[] {
  if (!isRecord(raw)) return [];
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const arr = Array.isArray(payload.heartbeats) ? payload.heartbeats : [];
  return arr
    .map(parseOneHeartbeat)
    .filter((hb): hb is HeartbeatDto => hb !== null);
}

const CRON_FIELD_BOUNDS: readonly (readonly [number, number])[] = [
  [0, 59], // minute
  [0, 23], // hour
  [1, 31], // day of month
  [1, 12], // month
  [0, 7], // day of week (0 and 7 both Sunday)
];

function isAsciiDigits(s: string): boolean {
  return s.length > 0 && /^[0-9]+$/.test(s);
}

function isValidCronField(field: string, min: number, max: number): boolean {
  if (!field) return false;
  const parts = field.split(",");
  for (const part of parts) {
    if (!part) return false;
    const slashParts = part.split("/");
    if (slashParts.length > 2) return false;
    const base = slashParts[0] ?? "";
    if (slashParts.length === 2) {
      const stepStr = slashParts[1] ?? "";
      if (!isAsciiDigits(stepStr)) return false;
      const step = Number(stepStr);
      if (!Number.isInteger(step) || step < 1) return false;
    }
    if (base === "*") continue;
    if (base.includes("-")) {
      const rangeParts = base.split("-");
      if (rangeParts.length !== 2) return false;
      const [startStr, endStr] = rangeParts;
      if (!isAsciiDigits(startStr) || !isAsciiDigits(endStr)) return false;
      const start = Number(startStr);
      const end = Number(endStr);
      if (start < min || end > max || start > end) return false;
    } else {
      if (!isAsciiDigits(base)) return false;
      const val = Number(base);
      if (val < min || val > max) return false;
    }
  }
  return true;
}

/** Validates a standard 5-field cron expression (`minute hour dom month dow`). */
export function isValidCronExpression(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  const fields = trimmed.split(/\s+/);
  if (fields.length !== 5) return false;
  for (let i = 0; i < 5; i++) {
    const [min, max] = CRON_FIELD_BOUNDS[i];
    if (!isValidCronField(fields[i], min, max)) return false;
  }
  return true;
}

/** Validates Heartbeat cron & prompt fields before sending create/update RPC. */
export function validateHeartbeatDraft(draft: {
  readonly cron: string;
  readonly prompt: string;
}): HeartbeatValidationResult {
  if (!isValidCronExpression(draft.cron)) {
    return { ok: false, field: "cron" };
  }
  if (!draft.prompt.trim()) {
    return { ok: false, field: "prompt" };
  }
  return { ok: true };
}

/**
 * Returns `true` when the session currently has at least one blocking permission
 * approval request (excluding pure multi-step user question cards).
 */
export function isSteerBlockedByPermission(
  pending: number | readonly { readonly permissionId?: string; readonly isQuestion?: boolean }[],
): boolean {
  if (typeof pending === "number") return pending > 0;
  return pending.some((req) => !req.isQuestion);
}

/** Parses `send_agent_message_response` when invoked with `urgency: "steer"`. */
export function parseSteerResponse(raw: unknown): ParsedSteerOutcome {
  if (!isRecord(raw)) {
    return { kind: "failed", reason: "Malformed steer response" };
  }
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const status = typeof payload.status === "string" ? payload.status : "";
  const result = isRecord(payload.result) ? payload.result : {};

  if (status === "steered") {
    const steer = isRecord(result.steer) ? result.steer : {};
    const steerStatus = typeof steer.status === "string" ? steer.status : "";
    if (steerStatus === "accepted") {
      return {
        kind: "accepted",
        turnId: typeof steer.turnId === "string" ? steer.turnId : "",
        deniedBlockingPermission: steer.deniedBlockingPermission === true,
      };
    }
    if (steerStatus === "unavailable") {
      return {
        kind: "unavailable",
        reason: typeof steer.reason === "string" ? steer.reason : "Unavailable",
      };
    }
    return {
      kind: "failed",
      reason: typeof steer.reason === "string" ? steer.reason : "Steer failed",
    };
  }

  if (status === "queued") {
    const item = parseOneQueueItem(result.queueItem) ?? undefined;
    return { kind: "queued", item };
  }

  if (status === "started") {
    return {
      kind: "started",
      turnId: typeof result.turnId === "string" ? result.turnId : undefined,
    };
  }

  return { kind: "failed", reason: `Unexpected send status: ${status || "unknown"}` };
}

/** Extracts non-empty retracted unread steer texts returned by `cancel_agent_response`. */
export function extractRetractedSteerTexts(raw: unknown): string[] {
  if (!isRecord(raw)) return [];
  const payload = isRecord(raw.payload) ? raw.payload : raw;
  const arr = Array.isArray(payload.retractedSteerTexts) ? payload.retractedSteerTexts : [];
  return arr
    .filter((v): v is string => typeof v === "string")
    .map((v) => v.trim())
    .filter((v) => v.length > 0);
}

/** Joins retracted unread steer messages for one-click composer refill. */
export function buildRefillText(texts: readonly string[]): string {
  return texts
    .map((t) => t.trim())
    .filter((t) => t.length > 0)
    .join("\n\n");
}
