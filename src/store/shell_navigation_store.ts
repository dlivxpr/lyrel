/**
 * Single-owner store for desktop shell navigation triggers, sheet open signals,
 * and cross-window route opening. Extracted from `AppShell.tsx` to eliminate
 * production import cycles with `WorkspaceScreen`, `Sidebar`, `NewWorkspaceScreen`,
 * and `SettingsPage`.
 */
import { signal, type JSX, type Point } from "nsh";
import { Window } from "nsh/desktop";
import { t } from "nsh/i18n";
import {
  formatRoutePath,
  formatRouteTitle,
  isMultiWindowSupported,
  windowIdForRoute,
  type AppRoute,
} from "../router";
import { setShellStatusBanner } from "./shell_store";

export interface LaunchedAgentHint {
  readonly workspaceKey: string;
  readonly agentId: string | null;
  readonly provider?: string;
  readonly model?: string;
  readonly thinking?: string;
  readonly tabKind?: "agent" | "terminal";
}

const importSessionOpenSignal = signal(false);
const newWorkspaceProjectIdSignal = signal<string | null>(null);
const newWorkspaceHostIdSignal = signal<string | null>(null);
const launchedAgentHintSignal = signal<LaunchedAgentHint | null>(null);
const lastNonSettingsRouteSignal = signal<AppRoute>({ kind: "home" });

export function importSessionOpen(): boolean {
  return importSessionOpenSignal();
}

export function setImportSessionOpen(open: boolean): void {
  importSessionOpenSignal.set(open);
}

/** Opens the dedicated Import Session sheet. */
export function openImportSessionSheet(): void {
  importSessionOpenSignal.set(true);
}

export function newWorkspaceProjectId(): string | null {
  return newWorkspaceProjectIdSignal();
}

export function setNewWorkspaceProjectId(projectId: string | null): void {
  newWorkspaceProjectIdSignal.set(projectId);
}

export function newWorkspaceHostId(): string | null {
  return newWorkspaceHostIdSignal();
}

export function setNewWorkspaceHostId(hostId: string | null): void {
  newWorkspaceHostIdSignal.set(hostId);
}

/** Targets a specific project (and optional host) for the New Workspace surface. */
export function openNewWorkspaceForProject(
  projectId: string | null,
  hostId?: string | null,
): void {
  newWorkspaceProjectIdSignal.set(projectId);
  newWorkspaceHostIdSignal.set(hostId ?? null);
}

export function launchedAgentHint(): LaunchedAgentHint | null {
  return launchedAgentHintSignal();
}

export function setLaunchedAgentHint(hint: LaunchedAgentHint | null): void {
  launchedAgentHintSignal.set(hint);
}

export function lastNonSettingsRoute(): AppRoute {
  return lastNonSettingsRouteSignal();
}

export function setLastNonSettingsRoute(route: AppRoute): void {
  lastNonSettingsRouteSignal.set(route);
}

export function openDesktopRouteWindow(
  route: AppRoute,
  renderContent: (targetRoute: AppRoute) => JSX.Element,
  placement?: { origin?: Point; defaultPosition?: "center" },
): boolean {
  if (!isMultiWindowSupported()) return false;
  const winId = windowIdForRoute(route);
  const title = formatRouteTitle(route);
  Window.open(() => renderContent(route), {
    id: winId,
    title,
    titleBar: { style: "hidden" },
    defaultSize: { width: 1200, height: 800 },
    defaultPosition: placement?.origin ?? placement?.defaultPosition ?? "center",
    restoreBounds: true,
    smoothWheel: true,
  });
  setShellStatusBanner(
    t("shell.actions.windowOpened", { route: formatRoutePath(route) }),
  );
  return true;
}
