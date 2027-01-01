import type { DirectoryProjectView, DirectoryWorkspaceView } from "../components/directory_state";
import type { SidebarDisplayPreferences, SidebarGroupMode, SidebarSortMode, SidebarTitleSource } from "./shell_store";
import { sortWorkspaces } from "./shell_store";

/** A stable group of rows projected for the Sidebar virtualized list. */
export interface SidebarWorkspaceGroup {
  readonly key: string;
  readonly title: string;
  readonly projectId: string | null;
  readonly status: string | null;
  readonly workspaceIds: readonly string[];
}

/** Sidebar projection options kept free of UI signals for deterministic tests. */
export interface SidebarProjectionOptions {
  readonly groupMode: SidebarGroupMode;
  readonly sortMode: SidebarSortMode;
  readonly manualOrder?: readonly string[];
  readonly hostIds?: readonly string[];
  readonly projectIds?: readonly string[];
  readonly labels?: readonly string[];
  readonly showBackground?: boolean;
  readonly activeWorkspaceId?: string | null;
  readonly maxRowsPerGroup?: number;
}

/** Paseo-aligned Workspace leading rail state priority (highest urgency first). */
export type SidebarLeadingState =
  | "needs_input"
  | "failed"
  | "running"
  | "waiting"
  | "unread"
  | "idle";

export const SIDEBAR_LEADING_STATE_PRIORITY: readonly SidebarLeadingState[] = [
  "needs_input",
  "failed",
  "running",
  "waiting",
  "unread",
  "idle",
] as const;

export interface WorkspaceAttentionSnapshot {
  readonly unread?: boolean;
  readonly attentionReason?: "permission_request" | "finished" | "error" | null;
}

/**
 * Resolves the single leading-rail indicator state for a Sidebar workspace row
 * strictly in Paseo priority order: `needs_input` > `failed` > `running` > `waiting` > `unread` > `idle`.
 */
export function resolveSidebarWorkspaceLeadingState(
  workspace: Pick<DirectoryWorkspaceView, "status" | "unread" | "attentionReason" | "serviceHealth">,
  attention?: WorkspaceAttentionSnapshot,
): SidebarLeadingState {
  const status = workspace.status?.trim().toLowerCase() ?? "";
  const reason = attention?.attentionReason ?? workspace.attentionReason ?? null;
  const unread = Boolean(attention?.unread ?? workspace.unread);

  if (
    reason === "permission_request" ||
    status === "needs_input" ||
    status === "permission_request"
  ) {
    return "needs_input";
  }
  if (
    reason === "error" ||
    status === "failed" ||
    status === "error" ||
    workspace.serviceHealth === "error"
  ) {
    return "failed";
  }
  if (status === "running" || status === "working") {
    return "running";
  }
  if (status === "waiting") {
    return "waiting";
  }
  if (unread || reason === "finished" || status === "attention") {
    return "unread";
  }
  return "idle";
}

/** Returns the display title selected by Sidebar preferences. */
export function sidebarWorkspaceTitle(workspace: DirectoryWorkspaceView, source: SidebarTitleSource): string {
  if (source === "branch" && workspace.branch) return workspace.branch;
  return workspace.title ?? workspace.displayName;
}

/** Resolves the facts a visible workspace row needs, independently of its placement. */
export function projectSidebarWorkspaceDisplay(
  workspace: DirectoryWorkspaceView,
  titleSource: SidebarTitleSource,
  preferences: SidebarDisplayPreferences,
) {
  const title = sidebarWorkspaceTitle(workspace, titleSource);
  const { metaRows, ciStyle, trailing, pluginBadges } = preferences;
  const diff = trailing === "diff" ? workspace.diffStat : undefined;
  return {
    title,
    branch: metaRows.branch && workspace.branch !== title ? workspace.branch : null,
    changeRequest: metaRows.pullRequest ? workspace.changeRequest : undefined,
    checks: metaRows.checks && ciStyle !== "none" ? workspace.checksStatus : undefined,
    showCheckText: ciStyle === "iconAndText",
    showPluginBadge: metaRows.plugins && pluginBadges,
    diff: diff && (diff.additions > 0 || diff.deletions > 0) ? diff : undefined,
    timestamp: trailing === "timestamp" ? workspace.lastUserMessageAt ?? workspace.updatedAt : undefined,
  };
}

/** Applies host, project, label, and background filters without mutating input. */
export function filterSidebarWorkspaces(
  workspaces: readonly DirectoryWorkspaceView[],
  options: Pick<SidebarProjectionOptions, "hostIds" | "projectIds" | "labels" | "showBackground">,
): DirectoryWorkspaceView[] {
  const hosts = new Set(options.hostIds ?? []);
  const projects = new Set(options.projectIds ?? []);
  const labels = new Set((options.labels ?? []).map((label) => label.toLowerCase()));
  return workspaces.filter((workspace) => {
    if (hosts.size > 0 && !hosts.has(workspace.hostId)) return false;
    if (projects.size > 0 && (!workspace.projectId || !projects.has(workspace.projectId))) return false;
    if (labels.size > 0 && !workspace.labels.some((label) => labels.has(label.toLowerCase()))) return false;
    if (!options.showBackground && workspace.kind?.toLowerCase() === "background") return false;
    return !workspace.archivedAt;
  });
}

/** Sorts workspace rows, preserving the explicitly persisted manual order. */
export function sortSidebarWorkspaces(
  workspaces: readonly DirectoryWorkspaceView[],
  mode: SidebarSortMode,
  manualOrder: readonly string[] = [],
): DirectoryWorkspaceView[] {
  if (mode !== "manual") return sortWorkspaces(workspaces, mode);
  const rank = new Map(manualOrder.map((id, index) => [id, index]));
  return [...workspaces].sort((a, b) => {
    const ar = rank.get(a.workspaceId) ?? Number.MAX_SAFE_INTEGER;
    const br = rank.get(b.workspaceId) ?? Number.MAX_SAFE_INTEGER;
    return ar - br || a.workspaceId.localeCompare(b.workspaceId);
  });
}

/** Groups and truncates rows for the Sidebar projection; active rows always remain visible. */
export function projectSidebarGroups(
  workspaces: readonly DirectoryWorkspaceView[],
  projects: readonly DirectoryProjectView[],
  options: SidebarProjectionOptions,
): SidebarWorkspaceGroup[] {
  const filtered = sortSidebarWorkspaces(filterSidebarWorkspaces(workspaces, options), options.sortMode, options.manualOrder);
  const maxRows = options.maxRowsPerGroup ?? 7;
  const projectNames = new Map(projects.map((project) => [`${project.hostId}:${project.projectId}`, project.customName ?? project.displayName]));
  const grouped = new Map<string, DirectoryWorkspaceView[]>();
  for (const workspace of filtered) {
    const projectKey = workspace.projectId ? `${workspace.hostId}:${workspace.projectId}` : "__no_project__";
    const key = options.groupMode === "project"
      ? projectKey
      : options.groupMode === "status"
        ? workspace.status ?? "idle"
        : "all";
    const rows = grouped.get(key) ?? [];
    rows.push(workspace);
    grouped.set(key, rows);
  }
  return [...grouped.entries()].map(([key, rows]) => {
    const visible = rows.length <= maxRows || options.groupMode === "none"
      ? rows
      : rows.filter((row, index) => index < maxRows || row.workspaceId === options.activeWorkspaceId || row.kind !== "done");
    const [hostId, projectId] = key.split(":");
    return {
      key,
      title: options.groupMode === "project"
        ? (projectId ? projectNames.get(key) ?? projectId : "No project")
        : options.groupMode === "status" ? key : "Workspaces",
      projectId: options.groupMode === "project" && projectId ? projectId : null,
      status: options.groupMode === "status" ? key : null,
      workspaceIds: visible.map((row) => row.workspaceId),
    };
  });
}

/** Caps pinned workspaces to Paseo's first twenty and reports whether more exist. */
export function projectPinnedWorkspaces(workspaces: readonly DirectoryWorkspaceView[], limit = 20): { rows: DirectoryWorkspaceView[]; hasMore: boolean } {
  const pinned = workspaces.filter((workspace) => workspace.pinned && !workspace.archivedAt);
  return { rows: pinned.slice(0, limit), hasMore: pinned.length > limit };
}
