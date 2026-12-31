/**
 * Synchronized read-only mirror of Rust-owned `HostRuntime` / `HostApi`
 * directory state. All mutations go exclusively through `HostApi` / `HostRuntime`;
 * TSX never becomes a second write owner for Host, Project, Workspace, or Label data.
 */
import { batch, signal } from "nsh";
import {
  HostRuntime,
  type HostSummaryDto,
  type MergedWorkspaceLabelDto,
} from "lyrel-native";
import { applyScriptStatusUpdate } from "../automation/scripts/store";
import { createHostUsageClient } from "../usage/api";
import { applyUsageStreamEvent, syncHostUsage, usageLoading, usageReports } from "../usage/store";

export interface DirectoryWorkspaceView {
  readonly hostId: string;
  readonly hostLabel: string;
  readonly workspaceId: string;
  readonly projectId?: string | null;
  readonly projectName?: string;
  readonly displayName: string;
  readonly title?: string | null;
  readonly cwd: string;
  readonly labels: readonly string[];
  readonly pinned: boolean;
  readonly archivedAt?: string | null;
  readonly lastUserMessageAt?: string | null;
  readonly updatedAt?: string | null;
  readonly status?: string | null;
  readonly statusChangeAt?: string | null;
  readonly kind?: string;
  readonly backing?: string;
  readonly branch?: string | null;
  readonly changeRequest?: { readonly number: number };
  readonly checksStatus?: "success" | "failure" | "pending";
  readonly diffStat?: { readonly additions: number; readonly deletions: number };
  readonly baseRef?: string | null;
  readonly directoryLeftBehind?: boolean;
  readonly fromCache: boolean;
  /** Single reserved Service health slot placeholder (live Services arrive in Slice 6). */
  readonly serviceHealth: "idle" | "healthy" | "warning" | "error";
  /** Optional **Connected host** route provenance when discovered through a peer Daemon. */
  readonly connectedHostRoute?: string | null;
  /** Optional count of active **Subagent** sessions discovered for this Workspace. */
  readonly subagentCount?: number;
}

export interface DirectoryProjectView {
  readonly hostId: string;
  readonly projectId: string;
  readonly displayName: string;
  readonly customName?: string | null;
  readonly rootPath: string;
}

const hostsMirrorSignal = signal<HostSummaryDto[]>([]);
const workspacesMirrorSignal = signal<DirectoryWorkspaceView[]>([]);
const projectsMirrorSignal = signal<DirectoryProjectView[]>([]);
const mergedLabelsMirrorSignal = signal<MergedWorkspaceLabelDto[]>([]);
const loadingSignal = signal(false);
const initialSyncSettledSignal = signal(false);
const hydratedWorkspaceHostsSignal = signal<ReadonlySet<string>>(new Set());
let directoryRefreshId = 0;
const lastErrorSignal = signal<string | null>(null);
const selectedWorkspaceKeySignal = signal<string | null>(null);

const subscriptionStops = new Map<string, () => void>();
const scriptStatusStops = new Map<string, () => void>();
let runtimeEventStop: (() => void) | null = null;
let hostsAccessorStop = false;

export function hostsMirror(): HostSummaryDto[] {
  return hostsMirrorSignal();
}

export function workspacesMirror(): DirectoryWorkspaceView[] {
  return workspacesMirrorSignal();
}

export function projectsMirror(): DirectoryProjectView[] {
  return projectsMirrorSignal();
}

export function mergedLabelsMirror(): MergedWorkspaceLabelDto[] {
  return mergedLabelsMirrorSignal();
}

export function directoryLoading(): boolean {
  return loadingSignal();
}

/** `true` once at least one initial Directory sync pass has settled. */
export function directoryInitialSyncSettled(): boolean {
  return initialSyncSettledSignal();
}

/** True when all currently connected hosts have supplied live project and workspace lists. */
export function hasHydratedWorkspaces(): boolean {
  const hydrated = hydratedWorkspaceHostsSignal();
  const hosts = hostsMirror();
  return hosts.some((host) => host.state === "connected") &&
    hosts.every((host) => host.state !== "connected" || hydrated.has(host.hostId));
}

export function directoryError(): string | null {
  return lastErrorSignal();
}

export function selectedWorkspaceKey(): string | null {
  return selectedWorkspaceKeySignal();
}

export function setSelectedWorkspaceKey(key: string | null): void {
  selectedWorkspaceKeySignal.set(key);
}

export function findWorkspaceByIds(
  hostId: string,
  workspaceId: string,
): DirectoryWorkspaceView | undefined {
  return workspacesMirrorSignal().find(
    (w) => w.hostId === hostId && w.workspaceId === workspaceId,
  );
}

function asArray<T>(val: unknown): T[] {
  return Array.isArray(val) ? (val as T[]) : [];
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

function nonnegativeCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function workspaceChecks(pullRequest: Record<string, unknown> | undefined): DirectoryWorkspaceView["checksStatus"] {
  const summary = pullRequest?.checksStatus;
  if (summary === "success" || summary === "failure" || summary === "pending") return summary;
  let status: DirectoryWorkspaceView["checksStatus"];
  for (const check of asArray(pullRequest?.checks)) {
    const result = asRecord(check)?.status;
    if (result === "failure") return result;
    if (result === "pending" || (result === "success" && status === undefined)) status = result;
  }
  return status;
}

function workspaceRowFacts(workspace: Record<string, unknown>) {
  const runtime = asRecord(workspace.gitRuntime);
  const branch = runtime?.currentBranch === undefined ? workspace.branch : runtime.currentBranch;
  const pullRequest = asRecord(asRecord(workspace.githubRuntime)?.pullRequest);
  // Older daemon payloads have just the URL (GitHub, Gitea/Forgejo, or GitLab).
  const number = pullRequest?.number ?? (typeof pullRequest?.url === "string"
    ? Number(pullRequest.url.match(/\/(?:pull|pulls|merge_requests)\/(\d+)(?:[/?#]|$)/)?.[1]) : undefined);
  const diff = asRecord(workspace.diffStat);
  const projectName = workspace.projectCustomName ?? workspace.projectDisplayName;
  return {
    projectName: typeof projectName === "string" && projectName.trim() ? projectName : undefined,
    branch: typeof branch === "string" && branch.trim() !== "HEAD" ? branch.trim() || null : null,
    changeRequest: nonnegativeCount(number) && number > 0 ? { number } : undefined,
    checksStatus: workspaceChecks(pullRequest),
    diffStat: nonnegativeCount(diff?.additions) && nonnegativeCount(diff?.deletions)
      ? { additions: diff.additions, deletions: diff.deletions } : undefined,
  } satisfies Pick<DirectoryWorkspaceView, "projectName" | "branch" | "changeRequest" | "checksStatus" | "diffStat">;
}

/** Pulls authoritative snapshots from Rust `HostRuntime` / `HostApi` into read-only TSX mirror signals. */
export async function refreshDirectoryMirror(options?: {
  subscribe?: boolean;
}): Promise<void> {
  const shouldSubscribe = options?.subscribe !== false;
  const refreshId = ++directoryRefreshId;
  loadingSignal.set(true);
  lastErrorSignal.set(null);
  try {
    const hosts = HostRuntime.listHosts();
    if (JSON.stringify(hosts) !== JSON.stringify(hostsMirrorSignal())) {
      hostsMirrorSignal.set(hosts);
    }

    const nextWorkspaces: DirectoryWorkspaceView[] = [];
    const nextProjects: DirectoryProjectView[] = [];
    const hydratedHosts = new Set<string>();

    for (const host of hosts) {
      let api;
      try {
        api = HostRuntime.getApi(host.hostId);
      } catch {
        continue;
      }

      let liveProjects = false;
      try {
        const projRes = (await api.listProjects()) as {
          fromCache?: boolean;
          payload?: { projects?: Array<Record<string, unknown>> };
        };
        liveProjects = !projRes?.fromCache && Array.isArray(projRes?.payload?.projects);
        for (const p of asArray<Record<string, unknown>>(projRes?.payload?.projects)) {
          const projectId = String(p.projectId ?? "");
          if (!projectId) continue;
          nextProjects.push({
            hostId: host.hostId,
            projectId,
            displayName: String(p.customName ?? p.displayName ?? projectId),
            customName: typeof p.customName === "string" ? p.customName : null,
            rootPath: String(p.rootPath ?? ""),
          });
        }
      } catch {
        // Offline / empty host — keep going for other hosts.
      }

      try {
        const wsRes = (await api.listWorkspaces(false)) as {
          fromCache?: boolean;
          payload?: {
            entries?: Array<Record<string, unknown>>;
            workspaces?: Array<Record<string, unknown>>;
          };
        };
        const fromCache = Boolean(wsRes?.fromCache);
        const wsList = wsRes?.payload?.entries ?? wsRes?.payload?.workspaces;
        if (host.state === "connected" && liveProjects && !fromCache && Array.isArray(wsList)) {
          hydratedHosts.add(host.hostId);
        }
        for (const w of asArray<Record<string, unknown>>(wsList)) {
          const workspaceId = String(w.workspaceId ?? w.id ?? "");
          if (!workspaceId) continue;
          const archivedAt = typeof w.archivedAt === "string" ? w.archivedAt : null;
          if (archivedAt) continue;
          nextWorkspaces.push({
            hostId: host.hostId,
            hostLabel: host.label,
            workspaceId,
            projectId: typeof w.projectId === "string" ? w.projectId : null,
            displayName: String(w.displayName ?? w.name ?? workspaceId),
            title: typeof w.title === "string" ? w.title : null,
            cwd: String(w.cwd ?? ""),
            labels: asArray<string>(w.labels).filter((x) => typeof x === "string"),
            pinned: Boolean(w.pinned),
            archivedAt,
            status: typeof w.status === "string" ? w.status : null,
            statusChangeAt: typeof w.statusChangeAt === "string" ? w.statusChangeAt : null,
            kind: typeof w.kind === "string" ? w.kind : undefined,
            backing: typeof w.backing === "string" ? w.backing : undefined,
            ...workspaceRowFacts(w),
            baseRef: typeof w.baseRef === "string" ? w.baseRef : null,
            directoryLeftBehind: Boolean(w.directoryLeftBehind),
            lastUserMessageAt:
              typeof w.lastUserMessageAt === "string" ? w.lastUserMessageAt : null,
            updatedAt: typeof w.updatedAt === "string" ? w.updatedAt : null,
            fromCache,
            serviceHealth: "idle",
            connectedHostRoute:
              typeof w.connectedHostRoute === "string" ? w.connectedHostRoute : null,
            subagentCount:
              typeof w.subagentCount === "number" ? w.subagentCount : undefined,
          });
        }
      } catch (err) {
        lastErrorSignal.set(String(err));
      }

      try {
        await api.listWorkspaceLabels();
      } catch {
        // Ignore label fetch error if host disconnected without cache.
      }

      // Ensure an owned directory subscription exists per host (requires a reactive owner).
      if (shouldSubscribe && !subscriptionStops.has(host.hostId)) {
        try {
          const stop = api.subscribeDirectory("default", () => {
            void refreshDirectoryMirror();
          });
          subscriptionStops.set(host.hostId, stop);
        } catch {
          // Called outside a reactive owner (e.g. one-shot async hydration in fixtures).
        }
      }

      if (shouldSubscribe && !scriptStatusStops.has(host.hostId)) {
        try {
          const stop = api.onScriptStatusUpdate("*", (event) => {
            applyScriptStatusUpdate(event);
          });
          scriptStatusStops.set(host.hostId, stop);
        } catch {
          // Ignore when host runtime lacks listener owner or offline.
        }
      }

      api.dispose();
    }

    if (refreshId === directoryRefreshId) {
      batch(() => {
        projectsMirrorSignal.set(nextProjects);
        workspacesMirrorSignal.set(nextWorkspaces);
        mergedLabelsMirrorSignal.set(HostRuntime.mergedWorkspaceLabels());
        hydratedWorkspaceHostsSignal.set(hydratedHosts);
      });
    }
  } finally {
    if (refreshId === directoryRefreshId) {
      loadingSignal.set(false);
      initialSyncSettledSignal.set(true);
    }
  }
}

/**
 * Starts listening to `HostRuntime.onEvent` so the TSX read-only mirror stays
 * synchronized with Rust-owned host lifecycle and subscription events.
 */
export async function startDirectorySync(): Promise<() => void> {
  if (!runtimeEventStop) {
    runtimeEventStop = await HostRuntime.onEvent((evt) => {
      if (
        (evt.kind === "usageListReportsUpdate" || evt.kind === "usageReportChanged") &&
        evt.detail
      ) {
        applyUsageStreamEvent(evt.kind, evt.detail);
        return;
      }
      if (
        evt.kind === "hostAdded" ||
        evt.kind === "hostUpdated" ||
        evt.kind === "hostRemoved" ||
        evt.kind === "connected" ||
        evt.kind === "disconnected" ||
        evt.kind === "subscriptionsRestored"
      ) {
        if (evt.kind === "disconnected" || evt.kind === "hostRemoved") {
          const hydrated = new Set(hydratedWorkspaceHostsSignal());
          if (hydrated.delete(evt.hostId)) hydratedWorkspaceHostsSignal.set(hydrated);
        }
        if (evt.kind === "hostRemoved") {
          const stop = subscriptionStops.get(evt.hostId);
          if (stop) {
            stop();
            subscriptionStops.delete(evt.hostId);
          }
          const scriptStop = scriptStatusStops.get(evt.hostId);
          if (scriptStop) {
            scriptStop();
            scriptStatusStops.delete(evt.hostId);
          }
        }
        void refreshDirectoryMirror();
        if (evt.kind === "connected" && evt.hostId) {
          try {
            const { client, dispose } = createHostUsageClient(evt.hostId);
            void syncHostUsage(client, { hostId: evt.hostId }).finally(() => dispose());
          } catch {
            // Non-fatal: host may already be disposed during shutdown/tests.
          }
        }
      }
    });
  }

  if (!hostsAccessorStop) {
    hostsAccessorStop = true;
    try {
      await HostRuntime.hosts();
    } catch {
      // Ignore in test environments if host accessor already initialized.
    }
  }

  await refreshDirectoryMirror();

  const connectedHost = hostsMirror().find((h) => h.state === "connected");
  if (connectedHost && usageReports().length === 0 && !usageLoading()) {
    try {
      const { client, dispose } = createHostUsageClient(connectedHost.hostId);
      void syncHostUsage(client, { hostId: connectedHost.hostId }).finally(() => dispose());
    } catch {
      // Non-fatal: host may already be disposed during shutdown/tests.
    }
  }

  return () => {
    stopDirectorySync();
  };
}

export function stopDirectorySync(): void {
  if (runtimeEventStop) {
    runtimeEventStop();
    runtimeEventStop = null;
  }
  for (const stop of subscriptionStops.values()) {
    stop();
  }
  subscriptionStops.clear();
  for (const stop of scriptStatusStops.values()) {
    stop();
  }
  scriptStatusStops.clear();
}

/** Clears mirror signals for isolated test cleanup. */
export function resetDirectoryMirror(): void {
  directoryRefreshId++;
  hydratedWorkspaceHostsSignal.set(new Set());
  hostsMirrorSignal.set([]);
  workspacesMirrorSignal.set([]);
  projectsMirrorSignal.set([]);
  mergedLabelsMirrorSignal.set([]);
  loadingSignal.set(false);
  initialSyncSettledSignal.set(false);
  lastErrorSignal.set(null);
  selectedWorkspaceKeySignal.set(null);
}

/** Seeds mirror signals in isolated headless fixture tests. */
export function seedDirectoryMirrorForTest(seed: {
  readonly hosts?: readonly HostSummaryDto[];
  readonly projects?: readonly DirectoryProjectView[];
  readonly workspaces?: readonly DirectoryWorkspaceView[];
}): void {
  batch(() => {
    if (seed.hosts !== undefined) hostsMirrorSignal.set([...seed.hosts]);
    if (seed.projects !== undefined) projectsMirrorSignal.set([...seed.projects]);
    if (seed.workspaces !== undefined) workspacesMirrorSignal.set([...seed.workspaces]);
  });
}
