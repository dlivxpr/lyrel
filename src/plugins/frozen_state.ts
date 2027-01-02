/**
 * Deeply frozen read-only `useLyrel()` state isolation layer for client plugins.
 *
 * Security invariants:
 * - Every snapshot and selector value returned to plugins is recursively `Object.freeze`d.
 * - Exposes strictly read-only views for Host, Project, Workspace, Agent session,
 *   Terminal, and File entries.
 * - NEVER exposes router internals, layout store mutators, `HostRuntime` connection
 *   controls, or `SecureStore`.
 */
import { computed, effect, signal, type Accessor } from "nsh";
import {
  hostsMirror,
  projectsMirror,
  workspacesMirror,
} from "../store/workspace_catalog_store";

/** Read-only Host view exposed to client plugins. */
export interface FrozenHostView {
  readonly hostId: string;
  readonly label: string;
  readonly state: string;
  readonly transport: string;
  readonly serverId: string | null;
}

/** Read-only Project view exposed to client plugins. */
export interface FrozenProjectView {
  readonly hostId: string;
  readonly projectId: string;
  readonly displayName: string;
  readonly rootPath: string;
}

/** Read-only Workspace view exposed to client plugins. */
export interface FrozenWorkspaceView {
  readonly hostId: string;
  readonly hostLabel: string;
  readonly workspaceId: string;
  readonly projectId: string | null;
  readonly displayName: string;
  readonly title: string | null;
  readonly cwd: string;
  readonly labels: readonly string[];
  readonly pinned: boolean;
  readonly branch: string | null;
  readonly kind: string | null;
  readonly lastUserMessageAt: string | null;
  readonly updatedAt: string | null;
}

/** Read-only Agent session view exposed to client plugins. */
export interface FrozenAgentView {
  readonly hostId: string;
  readonly agentId: string;
  readonly workspaceId: string | null;
  readonly title: string;
  readonly provider: string;
  readonly model: string | null;
  readonly isRunning: boolean;
}

/** Read-only Terminal view exposed to client plugins. */
export interface FrozenTerminalView {
  readonly hostId: string;
  readonly terminalId: string;
  readonly workspaceId: string | null;
  readonly title: string;
  readonly status: string;
}

/** Read-only File view exposed to client plugins. */
export interface FrozenFileView {
  readonly hostId: string;
  readonly workspaceId: string;
  readonly path: string;
  readonly language: string | null;
  readonly modified: boolean;
  readonly readOnly: true;
}

/** Complete deeply frozen read-only snapshot surfaced by `useLyrel()`. */
export interface LyrelReadOnlySnapshot {
  readonly activeHostId: string | null;
  readonly hosts: readonly FrozenHostView[];
  readonly projects: readonly FrozenProjectView[];
  readonly workspaces: readonly FrozenWorkspaceView[];
  readonly agents: readonly FrozenAgentView[];
  readonly terminals: readonly FrozenTerminalView[];
  readonly files: readonly FrozenFileView[];
}

/**
 * Recursively freezes plain objects and arrays in place so plugin mutations
 * fail immediately with `TypeError` in strict mode.
 */
export function deepFreeze<T>(value: T, seen = new WeakSet<object>()): Readonly<T> {
  if (value === null || typeof value !== "object") {
    return value;
  }
  const obj = value as unknown as object;
  if (seen.has(obj)) {
    return value;
  }
  seen.add(obj);

  if (Array.isArray(obj)) {
    for (let i = 0; i < obj.length; i++) {
      deepFreeze(obj[i], seen);
    }
  } else {
    const keys = Object.keys(obj);
    for (let i = 0; i < keys.length; i++) {
      deepFreeze((obj as Record<string, unknown>)[keys[i]], seen);
    }
  }

  return Object.freeze(value);
}

/** Shallow equality helper used by `useLyrel` selector subscriptions. */
export function shallowEqual(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (
    a === null ||
    b === null ||
    typeof a !== "object" ||
    typeof b !== "object"
  ) {
    return false;
  }
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) {
      return false;
    }
    for (let i = 0; i < a.length; i++) {
      if (!Object.is(a[i], b[i])) return false;
    }
    return true;
  }
  const recA = a as Record<string, unknown>;
  const recB = b as Record<string, unknown>;
  const keysA = Object.keys(recA);
  const keysB = Object.keys(recB);
  if (keysA.length !== keysB.length) return false;
  for (let i = 0; i < keysA.length; i++) {
    const key = keysA[i];
    if (!Object.prototype.hasOwnProperty.call(recB, key)) return false;
    if (!Object.is(recA[key], recB[key])) return false;
  }
  return true;
}

// Host-owned private source signals (never leaked directly to plugins).
const activeHostIdOverrideSignal = signal<string | null>(null);
const activeWorkspaceIdOverrideSignal = signal<string | null>(null);
const agentsViewSignal = signal<FrozenAgentView[]>([]);
const terminalsViewSignal = signal<FrozenTerminalView[]>([]);
const filesViewSignal = signal<FrozenFileView[]>([]);

/** Host-internal publisher updating read-only Agent session views for plugins. */
export function publishPluginAgentViews(agents: readonly FrozenAgentView[]): void {
  agentsViewSignal.set(
    agents.map((a) => ({
      hostId: a.hostId,
      agentId: a.agentId,
      workspaceId: a.workspaceId ?? null,
      title: a.title,
      provider: a.provider,
      model: a.model ?? null,
      isRunning: Boolean(a.isRunning),
    })),
  );
}

/** Host-internal publisher updating read-only Terminal views for plugins. */
export function publishPluginTerminalViews(terminals: readonly FrozenTerminalView[]): void {
  terminalsViewSignal.set(
    terminals.map((t) => ({
      hostId: t.hostId,
      terminalId: t.terminalId,
      workspaceId: t.workspaceId ?? null,
      title: t.title,
      status: t.status,
    })),
  );
}

/** Host-internal publisher updating read-only File views for plugins. */
export function publishPluginFileViews(files: readonly FrozenFileView[]): void {
  filesViewSignal.set(
    files.map((f) => ({
      hostId: f.hostId,
      workspaceId: f.workspaceId,
      path: f.path,
      language: f.language ?? null,
      modified: Boolean(f.modified),
      readOnly: true,
    })),
  );
}

/** Host-internal publisher setting the preferred active host id for `useLyrel()`. */
export function publishPluginActiveHostId(hostId: string | null): void {
  activeHostIdOverrideSignal.set(hostId);
}

/** Host-internal publisher setting the currently viewed active workspace id for plugins/loaders. */
export function publishPluginActiveWorkspaceId(workspaceId: string | null): void {
  const trimmed = workspaceId?.trim() ?? "";
  activeWorkspaceIdOverrideSignal.set(trimmed.length > 0 ? trimmed : null);
}

/** Reads the active workspace id published by the host UI, if any. */
export function activePluginWorkspaceId(): string | null {
  return activeWorkspaceIdOverrideSignal();
}

/** Clears host-published plugin view projections (for isolated tests). */
export function resetPluginStateSources(): void {
  activeHostIdOverrideSignal.set(null);
  activeWorkspaceIdOverrideSignal.set(null);
  agentsViewSignal.set([]);
  terminalsViewSignal.set([]);
  filesViewSignal.set([]);
}

/** Builds a fresh, deeply frozen read-only snapshot of host-owned client state. */
export function buildLyrelSnapshot(): Readonly<LyrelReadOnlySnapshot> {
  const hosts: FrozenHostView[] = hostsMirror().map((h) => ({
    hostId: h.hostId,
    label: h.label,
    state: h.state,
    transport: h.transport,
    serverId: h.serverId ?? null,
  }));

  const projects: FrozenProjectView[] = projectsMirror().map((p) => ({
    hostId: p.hostId,
    projectId: p.projectId,
    displayName: p.customName ?? p.displayName,
    rootPath: p.rootPath,
  }));

  const workspaces: FrozenWorkspaceView[] = workspacesMirror().map((w) => ({
    hostId: w.hostId,
    hostLabel: w.hostLabel,
    workspaceId: w.workspaceId,
    projectId: w.projectId ?? null,
    displayName: w.displayName,
    title: w.title ?? null,
    cwd: w.cwd,
    labels: [...w.labels],
    pinned: Boolean(w.pinned),
    branch: w.branch ?? null,
    kind: w.kind ?? null,
    lastUserMessageAt: w.lastUserMessageAt ?? null,
    updatedAt: w.updatedAt ?? null,
  }));

  const agents: FrozenAgentView[] = agentsViewSignal().map((a) => ({ ...a }));
  const terminals: FrozenTerminalView[] = terminalsViewSignal().map((t) => ({ ...t }));
  const files: FrozenFileView[] = filesViewSignal().map((f) => ({ ...f, readOnly: true as const }));

  const override = activeHostIdOverrideSignal();
  const activeHostId =
    (override && hosts.some((h) => h.hostId === override) ? override : null) ??
    hosts.find((h) => h.state === "connected")?.hostId ??
    hosts[0]?.hostId ??
    null;

  return deepFreeze<LyrelReadOnlySnapshot>({
    activeHostId,
    hosts,
    projects,
    workspaces,
    agents,
    terminals,
    files,
  });
}

/**
 * Returns a deeply frozen read-only Lyrel state snapshot (or selected slice).
 * Safe to call inside reactive JSX bindings or closures.
 */
export function useLyrel(): Readonly<LyrelReadOnlySnapshot>;
export function useLyrel<S>(selector: (snapshot: Readonly<LyrelReadOnlySnapshot>) => S): Readonly<S>;
export function useLyrel<S>(
  selector?: (snapshot: Readonly<LyrelReadOnlySnapshot>) => S,
): Readonly<LyrelReadOnlySnapshot> | Readonly<S> {
  const snapshot = buildLyrelSnapshot();
  if (!selector) {
    return snapshot;
  }
  return deepFreeze(selector(snapshot));
}

/**
 * Creates a shallow-equality memoized reactive accessor over the deeply frozen
 * `useLyrel()` snapshot so consumers only re-run when selected fields change.
 */
export function createLyrelSelector<S>(
  selector: (snapshot: Readonly<LyrelReadOnlySnapshot>) => S,
): Accessor<Readonly<S>> {
  let hasPrev = false;
  let prevValue!: Readonly<S>;
  return computed<Readonly<S>>(() => {
    const next = deepFreeze(selector(buildLyrelSnapshot()));
    if (hasPrev && shallowEqual(prevValue, next)) {
      return prevValue;
    }
    hasPrev = true;
    prevValue = next;
    return next;
  });
}

/**
 * Subscribes a callback to a shallow-equality selector over `useLyrel()`.
 * Returns a cleanup function that stops future notifications and drops
 * tracking dependencies on `hostsMirror` / `projectsMirror` / `workspacesMirror`
 * immediately (NSH `effect()` returns `void`, so gating on `active()` before
 * reading `selected()` releases mirror subscriptions on unsubscribe).
 */
export function subscribeLyrel<S>(
  selector: (snapshot: Readonly<LyrelReadOnlySnapshot>) => S,
  listener: (value: Readonly<S>) => void,
): () => void {
  const selected = createLyrelSelector(selector);
  const active = signal(true);
  let hasEmitted = false;
  let lastValue!: Readonly<S>;
  let unsubscribed = false;

  effect(() => {
    if (!active()) return;
    const next = selected();
    if (hasEmitted && shallowEqual(lastValue, next)) {
      return;
    }
    hasEmitted = true;
    lastValue = next;
    listener(next);
  });

  return () => {
    if (unsubscribed) return;
    unsubscribed = true;
    active.set(false);
  };
}
