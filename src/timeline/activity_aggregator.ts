/**
 * Consecutive activity aggregation, turn summaries, and reference stabilization
 * for virtualized `AgentTimeline` `List` rows.
 */

import type { TimelineItemDto } from "lyrel-native";
import { normalizeToolCallKind } from "./tool_call_normalizer";

export interface TurnSummary {
  readonly turnId: string;
  readonly startSeq: number;
  readonly endSeq: number;
  readonly durationMs: number | null;
  /** Original timestamp of the last timeline item in the turn, when available. */
  readonly endedAt: string | null;
  readonly copyText: string;
  readonly completed: boolean;
}

export type TimelineDisplayEntry =
  | { readonly kind: "item"; readonly id: string; readonly item: TimelineItemDto }
  | {
      readonly kind: "tool_group";
      readonly id: string;
      readonly toolKind: string;
      readonly summaryLabel?: string;
      readonly items: readonly TimelineItemDto[];
      readonly runningCount: number;
      readonly failedCount: number;
      readonly completedCount: number;
    }
  | {
      readonly kind: "turn_summary";
      readonly id: string;
      readonly turnId: string;
      readonly toolCount: number;
      readonly reasoningCount: number;
      readonly summaryLabel: string;
      readonly items: readonly TimelineItemDto[];
      readonly runningCount: number;
      readonly failedCount: number;
    }
  | {
      readonly kind: "turn_footer";
      readonly id: string;
      readonly summary: TurnSummary;
    };

/**
 * Formats a natural-language deduplicated summary for a mixed-kind activity group
 * (e.g. "Ran 2 commands, read 3 files, edited 1 file").
 */
export function summarizeActivityGroup(items: readonly TimelineItemDto[]): string {
  const counts = new Map<string, number>();
  for (const entry of items) {
    if (entry.itemType === "reasoning") {
      counts.set("reasoning", (counts.get("reasoning") ?? 0) + 1);
      continue;
    }
    const payload = (entry.item && typeof entry.item === "object"
      ? entry.item
      : {}) as Record<string, unknown>;
    const kind = normalizeToolCallKind(payload);
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
  }
  const parts: string[] = [];
  const add = (n: number | undefined, singular: string, plural: string) => {
    if (!n) return;
    parts.push(`${n} ${n === 1 ? singular : plural}`);
  };
  add(counts.get("shell"), "command", "commands");
  add(counts.get("read"), "read", "reads");
  add(counts.get("search"), "search", "searches");
  add(counts.get("edit"), "edit", "edits");
  add(counts.get("write"), "write", "writes");
  add(counts.get("fetch"), "fetch", "fetches");
  add(counts.get("subagent"), "subagent", "subagents");
  const reasoningCount = counts.get("reasoning") ?? 0;
  for (const [k, n] of counts) {
    if (
      ![
        "shell",
        "read",
        "search",
        "edit",
        "write",
        "fetch",
        "subagent",
        "reasoning",
      ].includes(k)
    ) {
      add(n, k, `${k}s`);
    }
  }
  if (parts.length === 0 && reasoningCount > 0) {
    return "Thought";
  }
  return parts.length > 0 ? parts.join(", ") : `${items.length} actions`;
}

export interface GroupTimelineOptions {
  /** When `true`, also fold `reasoning` items into consecutive activity groups. */
  collapseReasoning?: boolean;
  /** When `true`, group mixed-kind consecutive tool calls into a single activity group. */
  mixedKinds?: boolean;
}

/**
 * Collapses consecutive `tool_call` (and optionally `reasoning`) rows into a single
 * `tool_group` entry keyed by stable domain ID `group:<firstItemId>`.
 */
export function groupTimelineItems(
  items: readonly TimelineItemDto[],
  options?: GroupTimelineOptions,
): TimelineDisplayEntry[] {
  const out: TimelineDisplayEntry[] = [];
  const collapseReasoning = Boolean(options?.collapseReasoning);
  const mixedKinds = Boolean(options?.mixedKinds);
  const isGroupable = (entry: TimelineItemDto): boolean =>
    entry.itemType === "tool_call" || (collapseReasoning && entry.itemType === "reasoning");
  let i = 0;

  while (i < items.length) {
    const current = items[i];
    if (!isGroupable(current)) {
      out.push({ kind: "item", id: current.id, item: current });
      i += 1;
      continue;
    }

    const payload = (current.item && typeof current.item === "object"
      ? current.item
      : {}) as Record<string, unknown>;
    const toolKind =
      current.itemType === "reasoning" ? "reasoning" : normalizeToolCallKind(payload);
    const run: TimelineItemDto[] = [current];
    let j = i + 1;

    while (j < items.length && isGroupable(items[j])) {
      if (!mixedKinds) {
        const nextKind =
          items[j].itemType === "reasoning"
            ? "reasoning"
            : normalizeToolCallKind(
                (items[j].item && typeof items[j].item === "object"
                  ? items[j].item
                  : {}) as Record<string, unknown>,
              );
        if (nextKind !== toolKind) break;
      }
      run.push(items[j]);
      j += 1;
    }

    if (run.length === 1) {
      out.push({ kind: "item", id: current.id, item: current });
    } else {
      let runningCount = 0;
      let failedCount = 0;
      let completedCount = 0;
      const kindsSet = new Set<string>();
      for (const entry of run) {
        if (entry.itemType === "reasoning") {
          kindsSet.add("reasoning");
          if (entry.streaming) runningCount += 1;
          else completedCount += 1;
          continue;
        }
        const p = (entry.item && typeof entry.item === "object"
          ? entry.item
          : {}) as Record<string, unknown>;
        kindsSet.add(normalizeToolCallKind(p));
        const status = typeof p.status === "string" ? p.status : "running";
        if (status === "running") runningCount += 1;
        else if (status === "failed") failedCount += 1;
        else completedCount += 1;
      }
      out.push({
        kind: "tool_group",
        id: `group:${run[0].id}`,
        toolKind: kindsSet.size === 1 ? [...kindsSet][0] : "mixed",
        summaryLabel: kindsSet.size > 1 ? summarizeActivityGroup(run) : undefined,
        items: run,
        runningCount,
        failedCount,
        completedCount,
      });
    }

    i = j;
  }

  return out;
}

function isNonTurnTimelineItem(item: TimelineItemDto): boolean {
  if (item.itemType === "provider_switch" || item.itemType === "compaction") {
    return true;
  }
  if (
    !item.turnId &&
    (item.itemType === "error" || item.itemType === "notification" || item.itemType === "plugin")
  ) {
    return true;
  }
  return false;
}

function isConversationalTurnItem(item: TimelineItemDto): boolean {
  return (
    item.itemType === "user_message" ||
    item.itemType === "assistant_message" ||
    item.itemType === "tool_call" ||
    item.itemType === "reasoning"
  );
}

/**
 * Computes per-turn summaries (plain text for Copy, sequence span, duration, completion status).
 */
export function buildTurnSummaries(
  items: readonly TimelineItemDto[],
  isRunning: boolean,
  activeTurnId?: string | null,
): TurnSummary[] {
  const groups = new Map<string, TimelineItemDto[]>();
  const order: string[] = [];

  for (const item of items) {
    if (isNonTurnTimelineItem(item)) continue;
    const turnId = item.turnId ?? `seq_${item.seqStart}`;
    if (!groups.has(turnId)) {
      groups.set(turnId, []);
      order.push(turnId);
    }
    groups.get(turnId)!.push(item);
  }

  const turnOrder = order.filter((tid) => groups.get(tid)!.some(isConversationalTurnItem));

  return turnOrder.map((turnId, idx) => {
    const rows = groups.get(turnId)!;
    let startSeq = rows[0].seqStart;
    let endSeq = rows[0].seqEnd;
    let minMs: number | null = null;
    let maxMs: number | null = null;
    let endedAt: string | null = null;
    const textParts: string[] = [];

    for (const row of rows) {
      if (row.seqStart < startSeq) startSeq = row.seqStart;
      if (row.seqEnd > endSeq) endSeq = row.seqEnd;
      const ts = row.timestamp ? Date.parse(row.timestamp) : Number.NaN;
      if (Number.isFinite(ts)) {
        if (minMs === null || ts < minMs) minMs = ts;
        if (maxMs === null || ts > maxMs) {
          maxMs = ts;
          endedAt = row.timestamp ?? null;
        }
      }
      if (row.itemType === "assistant_message" && row.item && typeof row.item === "object") {
        const text = (row.item as Record<string, unknown>).text;
        if (typeof text === "string" && text.trim().length > 0) {
          textParts.push(text);
        }
      }
    }

    const isActive =
      isRunning && (activeTurnId ? turnId === activeTurnId : idx === turnOrder.length - 1);

    return {
      turnId,
      startSeq,
      endSeq,
      durationMs: minMs !== null && maxMs !== null && maxMs >= minMs ? maxMs - minMs : null,
      endedAt,
      copyText: textParts.join("\n\n"),
      completed: !isActive,
    };
  });
}

/**
 * Builds the virtualized `List` display array combining consecutive same-kind tool groups
 * and optional per-turn footer rows (each keyed by a stable domain ID).
 */
export function buildTimelineDisplayEntries(
  items: readonly TimelineItemDto[],
  isRunning: boolean,
  activeTurnId: string | null | undefined,
  includeTurnFooters: boolean,
  displayOptions?: {
    chatDisplay?: "full" | "collapseToolCalls" | "collapseTurns";
    autoExpandReasoning?: boolean;
  },
): TimelineDisplayEntry[] {
  const mode = displayOptions?.chatDisplay ?? "full";
  const collapseReasoning = displayOptions?.autoExpandReasoning === false;
  const groupOpts: GroupTimelineOptions = {
    collapseReasoning: collapseReasoning && mode !== "full",
    mixedKinds: mode === "collapseToolCalls",
  };

  if (!includeTurnFooters && mode !== "collapseTurns") {
    return groupTimelineItems(items, groupOpts);
  }

  const summaries = new Map(
    buildTurnSummaries(items, isRunning, activeTurnId).map((s) => [s.turnId, s]),
  );
  const out: TimelineDisplayEntry[] = [];
  let currentTurnId: string | null = null;
  let buffer: TimelineItemDto[] = [];

  const flushBuffer = (turnId: string | null): void => {
    if (buffer.length === 0) return;
    const summary = turnId ? summaries.get(turnId) : undefined;
    if (mode === "collapseTurns" && summary?.completed) {
      const workItems = buffer.filter(
        (it) => it.itemType === "tool_call" || it.itemType === "reasoning",
      );
      if (workItems.length > 0) {
        const userMessages = buffer.filter((it) => it.itemType === "user_message");
        const assistantMessages = buffer.filter(
          (it) =>
            it.itemType !== "user_message" &&
            it.itemType !== "tool_call" &&
            it.itemType !== "reasoning",
        );
        for (const u of userMessages) {
          out.push({ kind: "item", id: u.id, item: u });
        }
        let runningCount = 0;
        let failedCount = 0;
        let toolCount = 0;
        let reasoningCount = 0;
        for (const w of workItems) {
          if (w.itemType === "reasoning") {
            reasoningCount += 1;
            if (w.streaming) runningCount += 1;
          } else {
            toolCount += 1;
            const p = (w.item && typeof w.item === "object"
              ? w.item
              : {}) as Record<string, unknown>;
            if (p.status === "running") runningCount += 1;
            else if (p.status === "failed") failedCount += 1;
          }
        }
        out.push({
          kind: "turn_summary",
          id: `turn-summary:${turnId}`,
          turnId: turnId!,
          toolCount,
          reasoningCount,
          summaryLabel: summarizeActivityGroup(workItems),
          items: workItems,
          runningCount,
          failedCount,
        });
        for (const a of assistantMessages) {
          out.push({ kind: "item", id: a.id, item: a });
        }
      } else {
        out.push(...groupTimelineItems(buffer, groupOpts));
      }
    } else {
      out.push(...groupTimelineItems(buffer, groupOpts));
    }

    if (includeTurnFooters && turnId && summary && summary.completed) {
      out.push({
        kind: "turn_footer",
        id: `footer:${turnId}`,
        summary,
      });
    }
    buffer = [];
  };

  for (const item of items) {
    if (isNonTurnTimelineItem(item)) {
      flushBuffer(currentTurnId);
      currentTurnId = null;
      out.push({ kind: "item", id: item.id, item });
      continue;
    }
    const turnId = item.turnId ?? `seq_${item.seqStart}`;
    if (currentTurnId !== null && turnId !== currentTurnId) {
      flushBuffer(currentTurnId);
    }
    currentTurnId = turnId;
    buffer.push(item);
  }
  flushBuffer(currentTurnId);

  return out;
}

function timelineItemEqual(a: TimelineItemDto, b: TimelineItemDto): boolean {
  if (a === b) return true;
  if (
    a.id !== b.id ||
    a.itemType !== b.itemType ||
    a.seqStart !== b.seqStart ||
    a.seqEnd !== b.seqEnd ||
    a.streaming !== b.streaming ||
    a.turnId !== b.turnId ||
    a.timestamp !== b.timestamp
  ) {
    return false;
  }
  if (a.item === b.item) return true;
  try {
    return JSON.stringify(a.item) === JSON.stringify(b.item);
  } catch {
    return false;
  }
}

function displayEntryEqual(a: TimelineDisplayEntry, b: TimelineDisplayEntry): boolean {
  if (a === b) return true;
  if (a.kind !== b.kind || a.id !== b.id) return false;
  if (a.kind === "item" && b.kind === "item") {
    return timelineItemEqual(a.item, b.item);
  }
  if (a.kind === "tool_group" && b.kind === "tool_group") {
    return (
      a.toolKind === b.toolKind &&
      a.runningCount === b.runningCount &&
      a.failedCount === b.failedCount &&
      a.summaryLabel === b.summaryLabel &&
      a.items.length === b.items.length &&
      a.items.every((it, idx) => timelineItemEqual(it, b.items[idx]!))
    );
  }
  if (a.kind === "turn_summary" && b.kind === "turn_summary") {
    return (
      a.turnId === b.turnId &&
      a.summaryLabel === b.summaryLabel &&
      a.runningCount === b.runningCount &&
      a.failedCount === b.failedCount &&
      a.items.length === b.items.length &&
      a.items.every((it, idx) => timelineItemEqual(it, b.items[idx]!))
    );
  }
  if (a.kind === "turn_footer" && b.kind === "turn_footer") {
    return (
      a.summary.turnId === b.summary.turnId &&
      a.summary.completed === b.summary.completed &&
      a.summary.durationMs === b.summary.durationMs &&
      a.summary.copyText === b.summary.copyText &&
      a.summary.endedAt === b.summary.endedAt
    );
  }
  return false;
}

/**
 * Preserves exact object identity (`===`) for unchanged `TimelineDisplayEntry` rows
 * across streaming batches so NSH `List` only updates the actively changing row.
 */
export function stabilizeDisplayEntries(
  prev: readonly TimelineDisplayEntry[],
  next: readonly TimelineDisplayEntry[],
): TimelineDisplayEntry[] {
  if (prev.length === 0) return [...next];
  const prevById = new Map<string, TimelineDisplayEntry>();
  for (const entry of prev) {
    prevById.set(entry.id, entry);
  }
  let anyChanged = prev.length !== next.length;
  const stabilized = next.map((entry, idx) => {
    const existing = prevById.get(entry.id);
    if (existing && displayEntryEqual(existing, entry)) {
      if (prev[idx] !== existing) anyChanged = true;
      return existing;
    }
    anyChanged = true;
    return entry;
  });
  return anyChanged ? stabilized : (prev as TimelineDisplayEntry[]);
}
