/** Pure client projection for the **Background processes track** protocol seam.
 *
 * Current `HostApi` exposes no background process/monitor list or stop/dismiss
 * methods. This module validates caller-supplied snapshots so hosts advertising
 * process snapshot capabilities can plug in safely.
 */

export type BackgroundProcessesStatus =
  | "running"
  | "waiting"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "unknown";

export interface BackgroundProcessesItem {
  readonly id: string;
  readonly summary: string;
  readonly status: BackgroundProcessesStatus;
  readonly startedAt: string | null;
  readonly exitCode: number | null;
}

export interface BackgroundProcessesCounts {
  readonly total: number;
  readonly active: number;
  readonly finished: number;
}

const KNOWN_STATUS: Record<string, BackgroundProcessesStatus> = {
  running: "running",
  waiting: "waiting",
  succeeded: "succeeded",
  failed: "failed",
  cancelled: "cancelled",
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function normalizeStatus(value: unknown): BackgroundProcessesStatus {
  return typeof value === "string"
    ? KNOWN_STATUS[value.trim().toLowerCase()] ?? "unknown"
    : "unknown";
}

function parseExitCode(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) ? value : null;
}

/** Parses a bounded process snapshot, dropping malformed rows and preserving order. */
export function parseBackgroundProcessesSnapshot(raw: unknown): BackgroundProcessesItem[] {
  const rows = Array.isArray(raw)
    ? raw
    : isRecord(raw) && Array.isArray(raw.tasks)
      ? raw.tasks
      : [];
  const result: BackgroundProcessesItem[] = [];
  for (const row of rows) {
    if (!isRecord(row)) continue;
    const id = typeof row.id === "string" ? row.id.trim() : "";
    if (!id) continue;
    const summary = typeof row.summary === "string"
      ? row.summary.trim()
      : typeof row.command === "string"
        ? row.command.trim()
        : "";
    if (!summary) continue;
    result.push({
      id,
      summary,
      status: normalizeStatus(row.status),
      startedAt: typeof row.startedAt === "string" ? row.startedAt : null,
      exitCode: parseExitCode(row.exitCode),
    });
  }
  return result;
}

/** Computes stable active/finished counts used by the compact track label. */
export function summarizeBackgroundProcesses(
  items: readonly BackgroundProcessesItem[],
): BackgroundProcessesCounts {
  let active = 0;
  for (const item of items) {
    if (item.status === "running" || item.status === "waiting") active += 1;
  }
  return { total: items.length, active, finished: items.length - active };
}
