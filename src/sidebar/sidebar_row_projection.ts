import type { DirectoryProjectView, DirectoryWorkspaceView } from "../store/workspace_catalog_store";
import type { IconName } from "../ui";

export const META_ROWS = [
  { id: "branch", icon: "git-branch" },
  { id: "project", icon: "folder" },
  { id: "host", icon: "server" },
  { id: "pullRequest", icon: "git-pull-request" },
  { id: "checks", icon: "circle-check" },
  { id: "services", icon: "globe" },
  { id: "labels", icon: "tag" },
  { id: "plugins", icon: "blocks" },
] as const;

export const CHECK_PRESENTATION = {
  success: { icon: "check-circle", tone: "success", label: "shell.sidebar.checksPassed" },
  failure: { icon: "alert-circle", tone: "destructive", label: "shell.sidebar.checksFailed" },
  pending: { icon: "clock", tone: "warning", label: "shell.sidebar.checksPending" },
} as const;

export const STATUS_GROUP_ICON: Record<
  string,
  { icon: IconName; tone: "destructive" | "warning" | "success" | "info" | "muted-foreground" }
> = {
  needs_input: { icon: "circle-alert", tone: "warning" },
  failed: { icon: "circle-x", tone: "destructive" },
  error: { icon: "circle-x", tone: "destructive" },
  attention: { icon: "circle-check", tone: "success" },
  running: { icon: "circle-dot", tone: "info" },
  waiting: { icon: "clock", tone: "warning" },
  done: { icon: "circle-check", tone: "muted-foreground" },
  idle: { icon: "circle-dashed", tone: "muted-foreground" },
};

export const MAX_PINNED_VISIBLE = 20;
export const MAX_GROUP_VISIBLE = 7;
export const NO_PROJECT_GROUP_ID = "__no_project__";
export const PINNED_GROUP_ID = "__pinned__";

/** Discriminated row item fed to the virtualized Sidebar `<List>`. */
export type SidebarFlatRow =
  | {
      readonly kind: "groupHeader";
      readonly key: string;
      readonly groupId: string;
      readonly title: string;
      readonly isNoProject: boolean;
      readonly projectId: string | null;
      readonly statusBucket?: string;
    }
  | {
      readonly kind: "workspace";
      readonly key: string;
      readonly ws: DirectoryWorkspaceView;
      readonly indented: boolean;
      readonly outsideProjectGroup?: boolean;
    }
  | {
      readonly kind: "groupMore";
      readonly key: string;
      readonly groupId: string;
      readonly hiddenCount: number;
      readonly expanded: boolean;
    }
  | {
      readonly kind: "emptyWorkspaces";
      readonly key: string;
    }
  | {
      readonly kind: "emptyFiltered";
      readonly key: string;
    }
  | {
      readonly kind: "pinnedMore";
      readonly key: string;
    }
  | {
      readonly kind: "projectNewWorkspace";
      readonly key: string;
      readonly groupId: string;
      readonly projectId: string;
      readonly title: string;
    };

/**
 * Pure flattened row builder for the virtualized Sidebar `<List>`.
 * Keeps collapsed group state strictly keyed by `${hostId}:${projectId}` (domain `groupId`).
 */
export function buildSidebarFlatRows(
  rows: readonly DirectoryWorkspaceView[],
  projects: readonly DirectoryProjectView[],
  grouped: boolean,
  collapsedGroups: Readonly<Record<string, boolean>>,
  noProjectLabel: string,
  hasActiveFilter = false,
  groupMode: "project" | "status" | "none" = grouped ? "project" : "none",
  showAllPinned = false,
  expandedGroups: Readonly<Record<string, boolean>> = {},
  workspacesSectionCollapsed = false,
): SidebarFlatRow[] {
  if (rows.length === 0 && hasActiveFilter) {
    return [{ kind: "emptyFiltered", key: "empty:filtered" }];
  }
  const allPinned = rows.filter((ws) => ws.pinned);
  const pinned = showAllPinned ? allPinned : allPinned.slice(0, MAX_PINNED_VISIBLE);
  const pinnedOverflow = !showAllPinned && allPinned.length > pinned.length;
  const visibleRows = rows.filter((ws) => !ws.pinned);
  const pinnedCollapsed = Boolean(collapsedGroups[PINNED_GROUP_ID]);
  const pinnedRows: SidebarFlatRow[] =
    allPinned.length > 0
      ? [
          {
            kind: "groupHeader",
            key: "grp:pinned",
            groupId: PINNED_GROUP_ID,
            title: "Pinned",
            isNoProject: false,
            projectId: null,
          },
          ...(pinnedCollapsed
            ? []
            : [
                ...pinned.map((ws) => ({
                  kind: "workspace" as const,
                  key: `ws:${ws.hostId}:${ws.workspaceId}`,
                  ws,
                  indented: false,
                  outsideProjectGroup: true,
                })),
                ...(pinnedOverflow
                  ? [{ kind: "pinnedMore" as const, key: "pinned:more" }]
                  : []),
              ]),
        ]
      : [];

  if (workspacesSectionCollapsed) {
    return pinnedRows;
  }

  if (!grouped || groupMode === "none") {
    if (visibleRows.length === 0 && pinnedRows.length === 0) {
      return [{ kind: "emptyWorkspaces", key: "empty:all" }];
    }
    return [
      ...pinnedRows,
      ...visibleRows.map((ws) => ({
        kind: "workspace" as const,
        key: `ws:${ws.hostId}:${ws.workspaceId}`,
        ws,
        indented: false,
        outsideProjectGroup: true,
      })),
    ];
  }
  rows = visibleRows;

  const projectMap = new Map<string, DirectoryProjectView>();
  for (const p of projects) {
    projectMap.set(`${p.hostId}:${p.projectId}`, p);
  }
  const byProject = new Map<string, DirectoryWorkspaceView[]>();
  const noProjectRows: DirectoryWorkspaceView[] = [];
  const byStatus = new Map<string, DirectoryWorkspaceView[]>();
  for (const ws of rows) {
    const pKey = ws.projectId ? `${ws.hostId}:${ws.projectId}` : null;
    const status = ws.status ?? ws.kind ?? "idle";
    const statusBucket = byStatus.get(status) ?? [];
    statusBucket.push(ws);
    byStatus.set(status, statusBucket);
    if (pKey && projectMap.has(pKey)) {
      const bucket = byProject.get(pKey) ?? [];
      bucket.push(ws);
      byProject.set(pKey, bucket);
    } else {
      noProjectRows.push(ws);
    }
  }

  if (rows.length === 0 && projects.length === 0) {
    return pinnedRows.length > 0 ? pinnedRows : [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }

  const out: SidebarFlatRow[] = [...pinnedRows];
  const appendGroupRows = (
    groupId: string,
    groupRows: DirectoryWorkspaceView[],
    outsideProjectGroup: boolean,
  ) => {
    const expanded = Boolean(expandedGroups[groupId]);
    const capped =
      expanded || groupRows.length <= MAX_GROUP_VISIBLE
        ? groupRows
        : groupRows.filter((ws, index) => index < MAX_GROUP_VISIBLE || ws.kind !== "done");
    for (const ws of capped) {
      out.push({
        kind: "workspace",
        key: `ws:${ws.hostId}:${ws.workspaceId}`,
        ws,
        indented: true,
        outsideProjectGroup,
      });
    }
    const hiddenCount = groupRows.length - capped.length;
    if (hiddenCount > 0 || expanded) {
      out.push({
        kind: "groupMore",
        key: `more:${groupId}`,
        groupId,
        hiddenCount,
        expanded,
      });
    }
  };

  if (groupMode === "status") {
    for (const [status, statusRows] of byStatus) {
      const groupId = `status:${status}`;
      out.push({
        kind: "groupHeader",
        key: `grp:${groupId}`,
        groupId,
        title: status,
        isNoProject: false,
        projectId: null,
        statusBucket: status,
      });
      if (!collapsedGroups[groupId]) {
        appendGroupRows(groupId, statusRows, true);
      }
    }
    return out.length > 0 ? out : [{ kind: "emptyWorkspaces", key: "empty:all" }];
  }

  for (const p of projects) {
    const pKey = `${p.hostId}:${p.projectId}`;
    const pRows = byProject.get(pKey) ?? [];
    out.push({
      kind: "groupHeader",
      key: `grp:${p.hostId}:${p.projectId}`,
      groupId: pKey,
      title: p.customName ?? p.displayName,
      isNoProject: false,
      projectId: p.projectId,
    });
    if (!collapsedGroups[pKey] && !collapsedGroups[p.projectId]) {
      if (pRows.length === 0 && !hasActiveFilter) {
        out.push({
          kind: "projectNewWorkspace",
          key: `new:${pKey}`,
          groupId: pKey,
          projectId: p.projectId,
          title: p.customName ?? p.displayName,
        });
      } else {
        appendGroupRows(pKey, pRows, false);
      }
    }
  }
  if (noProjectRows.length > 0 || projects.length === 0) {
    out.push({
      kind: "groupHeader",
      key: `grp:${NO_PROJECT_GROUP_ID}`,
      groupId: NO_PROJECT_GROUP_ID,
      title: noProjectLabel,
      isNoProject: true,
      projectId: null,
    });
    if (!collapsedGroups[NO_PROJECT_GROUP_ID]) {
      appendGroupRows(NO_PROJECT_GROUP_ID, noProjectRows, true);
    }
  }
  return out;
}

export function formatRelativeTime(iso: string | null | undefined): string {
  if (!iso) return "";
  const ms = Date.parse(iso);
  if (!Number.isFinite(ms)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ms) / 1000));
  if (diffSec < 60) return "now";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return `${hrs}h`;
  const days = Math.floor(hrs / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  return `${months}mo`;
}
