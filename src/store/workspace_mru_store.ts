import { signal } from "nsh";
import type { DirectoryWorkspaceView } from "../components/directory_state";

export interface WorkspaceVisit {
  readonly key: string;
  readonly visitedAt: number;
}

const visits = signal<readonly WorkspaceVisit[]>([]);

export function workspaceKey(workspace: Pick<DirectoryWorkspaceView, "hostId" | "workspaceId">): string {
  return `${workspace.hostId}:${workspace.workspaceId}`;
}

export function recordWorkspaceVisit(key: string): void {
  if (visits()[0]?.key === key) return;
  visits.update((previous) => [{ key, visitedAt: Date.now() }, ...previous.filter((visit) => visit.key !== key)].slice(0, 100));
}

export function workspaceVisits(): readonly WorkspaceVisit[] {
  return visits();
}

export function orderRecentWorkspaces(
  rows: readonly DirectoryWorkspaceView[], history: readonly WorkspaceVisit[],
): DirectoryWorkspaceView[] {
  const remaining = new Map(rows.map((row) => [workspaceKey(row), row]));
  const ordered: DirectoryWorkspaceView[] = [];
  for (const visit of history) {
    const row = remaining.get(visit.key);
    if (!row) continue;
    ordered.push(row);
    remaining.delete(visit.key);
  }
  return ordered.concat([...remaining.values()].sort((a, b) =>
    (b.lastUserMessageAt ?? b.updatedAt ?? "").localeCompare(a.lastUserMessageAt ?? a.updatedAt ?? ""),
  ));
}

export function cycleWorkspaceIndex(index: number, step: number, length: number): number {
  return length > 0 ? (index + step + length) % length : -1;
}
