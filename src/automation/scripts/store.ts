/**
 * Synchronized read-only mirror of Rust/Daemon-owned **Workspace script** and
 * **Service** runtime state, driven exclusively by `HostApi.listWorkspaceScripts`
 * and `HostApi.onScriptStatusUpdate`.
 *
 * Rust/Daemon remains the single write owner; TSX keeps only transient action
 * flags, bounded status/output previews, and parsed errors.
 */
import { batch, signal } from "nsh";
import {
  HostRuntime,
  type ScriptActionResultDto,
  type ScriptStatusEntryDto,
  type ScriptStatusUpdateDto,
  type ScriptTunnelResultDto,
} from "lyrel-native";
import { parseClientError, type StructuredClientError } from "../../runtime/errors";

/** Maximum retained lines per script in the bounded output preview buffer. */
export const MAX_SCRIPT_OUTPUT_LINES = 200;
/** Maximum retained UTF-8 byte length per script in the bounded output preview buffer. */
export const MAX_SCRIPT_OUTPUT_BYTES = 16 * 1024;

export type ScriptPendingAction = "start" | "stop" | "restart";
export type TunnelPendingAction = "open" | "close";
export type TunnelProviderOption = "cloudflared" | "tailscale-funnel";
export type ServiceHealthSummary = "unhealthy" | "pending" | "healthy" | "idle";

/** Bounded per-script output preview snapshot. */
export interface ScriptOutputPreview {
  readonly lines: readonly string[];
  readonly truncated: boolean;
  readonly terminalId: string | null;
}

/** Minimal `HostApi` boundary interface for **Workspace scripts** & **Services**. */
export interface ScriptsHostClient {
  listWorkspaceScripts(workspaceId: string): Promise<ScriptStatusEntryDto[]>;
  startWorkspaceScript(workspaceId: string, scriptName: string): Promise<ScriptActionResultDto>;
  stopWorkspaceScript(workspaceId: string, scriptName: string): Promise<ScriptActionResultDto>;
  openWorkspaceScriptTunnel(
    workspaceId: string,
    scriptName: string,
    providerId: string,
  ): Promise<ScriptTunnelResultDto>;
  closeWorkspaceScriptTunnel(
    workspaceId: string,
    scriptName: string,
  ): Promise<ScriptTunnelResultDto>;
  onScriptStatusUpdate(
    workspaceId: string,
    listener: (event: ScriptStatusUpdateDto) => void,
  ): () => void;
}

/** Wraps `HostRuntime.getApi(hostId)` into a disposable [`ScriptsHostClient`]. */
export function createScriptsHostClient(hostId: string): {
  client: ScriptsHostClient;
  dispose: () => void;
} {
  const api = HostRuntime.getApi(hostId);
  return {
    client: {
      listWorkspaceScripts: (workspaceId) => api.listWorkspaceScripts(workspaceId),
      startWorkspaceScript: (workspaceId, scriptName) =>
        api.startWorkspaceScript(workspaceId, scriptName),
      stopWorkspaceScript: (workspaceId, scriptName) =>
        api.stopWorkspaceScript(workspaceId, scriptName),
      openWorkspaceScriptTunnel: (workspaceId, scriptName, providerId) =>
        api.openWorkspaceScriptTunnel(workspaceId, scriptName, providerId),
      closeWorkspaceScriptTunnel: (workspaceId, scriptName) =>
        api.closeWorkspaceScriptTunnel(workspaceId, scriptName),
      onScriptStatusUpdate: (workspaceId, listener) =>
        api.onScriptStatusUpdate(workspaceId, listener),
    },
    dispose: () => api.dispose(),
  };
}

// -----------------------------------------------------------------------------
// Private reactive mirror signals
// -----------------------------------------------------------------------------

const scriptsByKeySignal = signal<Record<string, ScriptStatusEntryDto[]>>({});
const loadingByKeySignal = signal<Record<string, boolean>>({});
const loadErrorByKeySignal = signal<Record<string, StructuredClientError | null>>({});
const pendingScriptActionSignal = signal<Record<string, ScriptPendingAction | null>>({});
const pendingTunnelActionSignal = signal<Record<string, TunnelPendingAction | null>>({});
const scriptActionErrorSignal = signal<Record<string, StructuredClientError | null>>({});
const tunnelActionErrorSignal = signal<Record<string, StructuredClientError | null>>({});
const outputByItemSignal = signal<Record<string, ScriptOutputPreview>>({});

const EMPTY_OUTPUT: ScriptOutputPreview = { lines: [], truncated: false, terminalId: null };
const loadSeqByKey = new Map<string, number>();

function wsKey(workspaceId: string, hostId?: string | null): string {
  const trimmedHost = hostId?.trim();
  return trimmedHost ? `${trimmedHost}::${workspaceId}` : workspaceId;
}

function itemKey(workspaceId: string, scriptName: string, hostId?: string | null): string {
  return `${wsKey(workspaceId, hostId)}##${scriptName}`;
}

function lookupByWorkspace<T>(
  record: Record<string, T>,
  workspaceId: string,
  hostId?: string | null,
): T | undefined {
  if (hostId && hostId.trim()) {
    return record[wsKey(workspaceId, hostId)];
  }
  if (Object.prototype.hasOwnProperty.call(record, workspaceId)) {
    return record[workspaceId];
  }
  const suffix = `::${workspaceId}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return record[k];
    }
  }
  return undefined;
}

function lookupByItem<T>(
  record: Record<string, T>,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): T | undefined {
  if (hostId && hostId.trim()) {
    return record[itemKey(workspaceId, scriptName, hostId)];
  }
  const bare = itemKey(workspaceId, scriptName);
  if (Object.prototype.hasOwnProperty.call(record, bare)) {
    return record[bare];
  }
  const suffix = `::${bare}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return record[k];
    }
  }
  return undefined;
}

function lookupEntriesForWorkspace(
  record: Record<string, ScriptStatusEntryDto[]>,
  workspaceId: string,
  hostId?: string | null,
): ScriptStatusEntryDto[] {
  if (hostId && hostId.trim()) {
    return record[wsKey(workspaceId, hostId)] ?? [];
  }
  if (Object.prototype.hasOwnProperty.call(record, workspaceId)) {
    return record[workspaceId];
  }
  const suffix = `::${workspaceId}`;
  const merged: ScriptStatusEntryDto[] = [];
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      merged.push(...record[k]);
    }
  }
  return merged;
}

// -----------------------------------------------------------------------------
// Pure domain helpers
// -----------------------------------------------------------------------------

/** Returns `true` when an entry represents a long-running **Service**. */
export function isServiceEntry(entry: ScriptStatusEntryDto): boolean {
  return (entry.kind ?? "").toLowerCase() === "service";
}

/** Splits entries into long-running **Services** and finite **Workspace scripts**. */
export function partitionWorkspaceScripts(entries: readonly ScriptStatusEntryDto[]): {
  services: ScriptStatusEntryDto[];
  scripts: ScriptStatusEntryDto[];
} {
  const services: ScriptStatusEntryDto[] = [];
  const scripts: ScriptStatusEntryDto[] = [];
  for (const entry of entries) {
    if (isServiceEntry(entry)) {
      services.push(entry);
    } else {
      scripts.push(entry);
    }
  }
  return { services, scripts };
}

/** Returns `true` when the lifecycle state represents an active process. */
export function isScriptActiveStatus(status: string): boolean {
  const s = status.toLowerCase();
  return s === "running" || s === "starting" || s === "stopping";
}

/** Returns `true` when an error indicates missing `tunnel.manage` / `workspace.write` permission. */
export function isTunnelPermissionError(
  error: StructuredClientError | null | undefined,
): boolean {
  if (!error) return false;
  const hay = `${error.code} ${error.daemonCode ?? ""} ${error.message}`.toLowerCase();
  return (
    hay.includes("err_access_denied") ||
    hay.includes("permission_denied") ||
    hay.includes("permission") ||
    hay.includes("forbidden") ||
    hay.includes("unauthorized") ||
    hay.includes("tunnel.manage") ||
    hay.includes("workspace.write") ||
    hay.includes("403")
  );
}

// -----------------------------------------------------------------------------
// Read accessors
// -----------------------------------------------------------------------------

/** Returns the latest mirrored `ScriptStatusEntryDto[]` for a **Workspace**. */
export function scriptsForWorkspace(
  workspaceId: string,
  hostId?: string | null,
): ScriptStatusEntryDto[] {
  return lookupEntriesForWorkspace(scriptsByKeySignal(), workspaceId, hostId);
}

/** Returns whether any **Service** in the **Workspace** is `unhealthy` or `failed`. */
export function workspaceHasUnhealthyService(
  workspaceId: string,
  hostId?: string | null,
): boolean {
  const entries = scriptsForWorkspace(workspaceId, hostId);
  return entries.some(
    (e) =>
      isServiceEntry(e) &&
      ((e.health ?? "").toLowerCase() === "unhealthy" ||
        e.status.toLowerCase() === "failed"),
  );
}

/** Summarizes **Service** health for the single-slot Sidebar indicator. */
export function workspaceServiceHealthSummary(
  workspaceId: string,
  hostId?: string | null,
): ServiceHealthSummary {
  const services = scriptsForWorkspace(workspaceId, hostId).filter(isServiceEntry);
  if (services.length === 0) return "idle";
  let hasPending = false;
  let hasHealthy = false;
  for (const svc of services) {
    const h = (svc.health ?? "").toLowerCase();
    const s = svc.status.toLowerCase();
    if (h === "unhealthy" || s === "failed") {
      return "unhealthy";
    }
    if (h === "pending" || s === "starting") {
      hasPending = true;
    } else if (h === "healthy" || s === "running") {
      hasHealthy = true;
    }
  }
  if (hasPending) return "pending";
  if (hasHealthy) return "healthy";
  return "idle";
}

export function scriptsLoading(workspaceId: string, hostId?: string | null): boolean {
  return Boolean(lookupByWorkspace(loadingByKeySignal(), workspaceId, hostId));
}

export function scriptsLoadError(
  workspaceId: string,
  hostId?: string | null,
): StructuredClientError | null {
  return lookupByWorkspace(loadErrorByKeySignal(), workspaceId, hostId) ?? null;
}

export function scriptPendingAction(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): ScriptPendingAction | null {
  return lookupByItem(pendingScriptActionSignal(), workspaceId, scriptName, hostId) ?? null;
}

export function tunnelPendingAction(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): TunnelPendingAction | null {
  return lookupByItem(pendingTunnelActionSignal(), workspaceId, scriptName, hostId) ?? null;
}

export function scriptActionError(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): StructuredClientError | null {
  return lookupByItem(scriptActionErrorSignal(), workspaceId, scriptName, hostId) ?? null;
}

export function tunnelActionError(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): StructuredClientError | null {
  return lookupByItem(tunnelActionErrorSignal(), workspaceId, scriptName, hostId) ?? null;
}

export function scriptOutputPreview(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): ScriptOutputPreview {
  return lookupByItem(outputByItemSignal(), workspaceId, scriptName, hostId) ?? EMPTY_OUTPUT;
}

// -----------------------------------------------------------------------------
// Bounded output buffer & state updaters
// -----------------------------------------------------------------------------

function approxBytes(lines: readonly string[]): number {
  let total = 0;
  for (const line of lines) {
    total += line.length + 1;
  }
  return total;
}

function resolveExistingItemKey(
  record: Record<string, ScriptOutputPreview>,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): string {
  if (hostId && hostId.trim()) {
    return itemKey(workspaceId, scriptName, hostId);
  }
  const bare = itemKey(workspaceId, scriptName);
  if (Object.prototype.hasOwnProperty.call(record, bare)) {
    return bare;
  }
  const suffix = `::${bare}`;
  for (const k of Object.keys(record)) {
    if (k.endsWith(suffix)) {
      return k;
    }
  }
  return bare;
}

/** Appends a line to the bounded per-script output preview ring buffer. */
export function appendScriptOutput(
  workspaceId: string,
  scriptName: string,
  text: string,
  options?: { hostId?: string | null; terminalId?: string | null },
): void {
  const existingMap = outputByItemSignal();
  const key = resolveExistingItemKey(existingMap, workspaceId, scriptName, options?.hostId);
  const current = existingMap[key] ?? EMPTY_OUTPUT;
  const incoming = text.split(/\r?\n/).filter((l) => l.length > 0);
  const nextLines = [...current.lines, ...incoming];
  let truncated = current.truncated;

  while (nextLines.length > MAX_SCRIPT_OUTPUT_LINES) {
    nextLines.shift();
    truncated = true;
  }
  while (nextLines.length > 1 && approxBytes(nextLines) > MAX_SCRIPT_OUTPUT_BYTES) {
    nextLines.shift();
    truncated = true;
  }

  outputByItemSignal.update((prev) => ({
    ...prev,
    [key]: {
      lines: nextLines,
      truncated,
      terminalId: options?.terminalId !== undefined ? options.terminalId : current.terminalId,
    },
  }));
}

function setScriptTerminalId(
  workspaceId: string,
  scriptName: string,
  terminalId: string | null,
  hostId?: string | null,
): void {
  if (!terminalId) return;
  const existingMap = outputByItemSignal();
  const key = resolveExistingItemKey(existingMap, workspaceId, scriptName, hostId);
  const current = existingMap[key] ?? EMPTY_OUTPUT;
  if (current.terminalId === terminalId) return;
  outputByItemSignal.update((prev) => ({
    ...prev,
    [key]: {
      lines: current.lines,
      truncated: current.truncated,
      terminalId,
    },
  }));
}

function upsertEntry(
  workspaceId: string,
  entry: ScriptStatusEntryDto,
  hostId?: string | null,
): void {
  const key = wsKey(workspaceId, hostId);
  scriptsByKeySignal.update((prev) => {
    const existing = prev[key] ?? [];
    const idx = existing.findIndex((item) => item.name === entry.name);
    const next =
      idx >= 0
        ? existing.map((item, i) => (i === idx ? entry : item))
        : [...existing, entry];
    return { ...prev, [key]: next };
  });
}

function patchTunnelOnEntry(
  workspaceId: string,
  scriptName: string,
  tunnel: ScriptStatusEntryDto["tunnel"],
  hostId?: string | null,
): void {
  const key = wsKey(workspaceId, hostId);
  scriptsByKeySignal.update((prev) => {
    const existing = prev[key];
    if (!existing) return prev;
    return {
      ...prev,
      [key]: existing.map((item) =>
        item.name === scriptName ? { ...item, tunnel: tunnel ?? null } : item,
      ),
    };
  });
}

function summarizeStatusChange(
  prev: ScriptStatusEntryDto | undefined,
  next: ScriptStatusEntryDto,
): string | null {
  if (!prev) return null;
  const parts: string[] = [];
  if (prev.status !== next.status) {
    parts.push(`status: ${prev.status} -> ${next.status}`);
  }
  if ((prev.health ?? null) !== (next.health ?? null)) {
    const detail = next.healthDetail ? ` (${next.healthDetail})` : "";
    parts.push(`health: ${next.health ?? "none"}${detail}`);
  }
  if (next.error && next.error !== prev.error) {
    parts.push(`error: ${next.error}`);
  }
  return parts.length > 0 ? parts.join(" | ") : null;
}

/** Applies a streaming `script_status_update` event from `HostApi.onScriptStatusUpdate`. */
export function applyScriptStatusUpdate(event: ScriptStatusUpdateDto): void {
  const key = wsKey(event.workspaceId, event.hostId);
  const previous = scriptsByKeySignal()[key] ?? [];
  const prevByName = new Map(previous.map((item) => [item.name, item]));

  batch(() => {
    scriptsByKeySignal.update((prev) => ({
      ...prev,
      [key]: [...event.scripts],
    }));
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: null }));
  });

  for (const nextEntry of event.scripts) {
    const line = summarizeStatusChange(prevByName.get(nextEntry.name), nextEntry);
    if (line) {
      appendScriptOutput(event.workspaceId, nextEntry.name, line, { hostId: event.hostId });
    }
  }
}

/** Subscribes to live `script_status_update` events for a workspace (or `"*"` for all). */
export function subscribeWorkspaceScripts(
  client: ScriptsHostClient,
  workspaceId: string,
): () => void {
  return client.onScriptStatusUpdate(workspaceId, (event) => {
    applyScriptStatusUpdate(event);
  });
}

// -----------------------------------------------------------------------------
// Async HostApi commands
// -----------------------------------------------------------------------------

/** Fetches the latest `ScriptStatusEntryDto[]` snapshot for a **Workspace**. */
export async function loadWorkspaceScripts(
  client: ScriptsHostClient,
  workspaceId: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = wsKey(workspaceId, hostId);
  const seq = (loadSeqByKey.get(key) ?? 0) + 1;
  loadSeqByKey.set(key, seq);

  batch(() => {
    loadingByKeySignal.update((prev) => ({ ...prev, [key]: true }));
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: null }));
  });

  try {
    const entries = await client.listWorkspaceScripts(workspaceId);
    if (loadSeqByKey.get(key) !== seq) return false;
    scriptsByKeySignal.update((prev) => ({ ...prev, [key]: [...entries] }));
    return true;
  } catch (err) {
    if (loadSeqByKey.get(key) !== seq) return false;
    const parsed = parseClientError(err);
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: parsed }));
    return false;
  } finally {
    if (loadSeqByKey.get(key) === seq) {
      loadingByKeySignal.update((prev) => ({ ...prev, [key]: false }));
    }
  }
}

function setPendingScript(
  key: string,
  action: ScriptPendingAction | null,
): void {
  pendingScriptActionSignal.update((prev) => ({ ...prev, [key]: action }));
}

function setScriptError(
  key: string,
  error: StructuredClientError | null,
): void {
  scriptActionErrorSignal.update((prev) => ({ ...prev, [key]: error }));
}

function setPendingTunnel(
  key: string,
  action: TunnelPendingAction | null,
): void {
  pendingTunnelActionSignal.update((prev) => ({ ...prev, [key]: action }));
}

function setTunnelError(
  key: string,
  error: StructuredClientError | null,
): void {
  tunnelActionErrorSignal.update((prev) => ({ ...prev, [key]: error }));
}

async function runStartInternal(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  const res = await client.startWorkspaceScript(workspaceId, scriptName);
  if (res.script) {
    upsertEntry(workspaceId, res.script, hostId);
  }
  if (res.terminalId) {
    setScriptTerminalId(workspaceId, scriptName, res.terminalId, hostId);
  }
  if (!res.ok) {
    setScriptError(key, parseClientError(res.error ?? "Failed to start script"));
    appendScriptOutput(workspaceId, scriptName, `start failed: ${res.error ?? "unknown error"}`, {
      hostId,
      terminalId: res.terminalId ?? undefined,
    });
    return false;
  }
  appendScriptOutput(
    workspaceId,
    scriptName,
    res.terminalId ? `started (terminal: ${res.terminalId})` : "started",
    { hostId, terminalId: res.terminalId ?? undefined },
  );
  return true;
}

async function runStopInternal(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  const res = await client.stopWorkspaceScript(workspaceId, scriptName);
  if (res.script) {
    upsertEntry(workspaceId, res.script, hostId);
  }
  if (!res.ok) {
    setScriptError(key, parseClientError(res.error ?? "Failed to stop script"));
    appendScriptOutput(workspaceId, scriptName, `stop failed: ${res.error ?? "unknown error"}`, {
      hostId,
    });
    return false;
  }
  appendScriptOutput(workspaceId, scriptName, "stopped", { hostId });
  return true;
}

/** Starts a finite **Workspace script** or long-running **Service**. */
export async function startScript(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  if (pendingScriptActionSignal()[key]) return false;
  batch(() => {
    setPendingScript(key, "start");
    setScriptError(key, null);
  });
  try {
    return await runStartInternal(client, workspaceId, scriptName, hostId);
  } catch (err) {
    const parsed = parseClientError(err);
    setScriptError(key, parsed);
    appendScriptOutput(workspaceId, scriptName, `start error [${parsed.code}]: ${parsed.message}`, {
      hostId,
    });
    return false;
  } finally {
    setPendingScript(key, null);
  }
}

/** Stops a running **Workspace script** or **Service**. */
export async function stopScript(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  if (pendingScriptActionSignal()[key]) return false;
  batch(() => {
    setPendingScript(key, "stop");
    setScriptError(key, null);
  });
  try {
    return await runStopInternal(client, workspaceId, scriptName, hostId);
  } catch (err) {
    const parsed = parseClientError(err);
    setScriptError(key, parsed);
    appendScriptOutput(workspaceId, scriptName, `stop error [${parsed.code}]: ${parsed.message}`, {
      hostId,
    });
    return false;
  } finally {
    setPendingScript(key, null);
  }
}

/** Restarts a **Workspace script** or **Service** (stops first when currently active). */
export async function restartScript(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  if (pendingScriptActionSignal()[key]) return false;
  batch(() => {
    setPendingScript(key, "restart");
    setScriptError(key, null);
  });
  try {
    const current = scriptsForWorkspace(workspaceId, hostId).find((e) => e.name === scriptName);
    if (current && isScriptActiveStatus(current.status)) {
      const stopped = await runStopInternal(client, workspaceId, scriptName, hostId);
      if (!stopped) return false;
    }
    return await runStartInternal(client, workspaceId, scriptName, hostId);
  } catch (err) {
    const parsed = parseClientError(err);
    setScriptError(key, parsed);
    appendScriptOutput(
      workspaceId,
      scriptName,
      `restart error [${parsed.code}]: ${parsed.message}`,
      { hostId },
    );
    return false;
  } finally {
    setPendingScript(key, null);
  }
}

/** Opens a public tunnel for a running **Service** via `workspace.script.tunnel.open.request`. */
export async function openServiceTunnel(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  providerId: TunnelProviderOption,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  if (pendingTunnelActionSignal()[key]) return false;
  batch(() => {
    setPendingTunnel(key, "open");
    setTunnelError(key, null);
  });
  try {
    const res = await client.openWorkspaceScriptTunnel(workspaceId, scriptName, providerId);
    if (res.tunnel !== undefined) {
      patchTunnelOnEntry(workspaceId, scriptName, res.tunnel ?? null, hostId);
    }
    if (!res.ok) {
      const parsed = parseClientError(res.error ?? "Failed to open Service tunnel");
      setTunnelError(key, parsed);
      appendScriptOutput(
        workspaceId,
        scriptName,
        `tunnel open failed [${parsed.code}]: ${parsed.message}`,
        { hostId },
      );
      return false;
    }
    appendScriptOutput(
      workspaceId,
      scriptName,
      `tunnel opened (${providerId})${res.tunnel?.url ? `: ${res.tunnel.url}` : ""}`,
      { hostId },
    );
    return true;
  } catch (err) {
    const parsed = parseClientError(err);
    setTunnelError(key, parsed);
    appendScriptOutput(
      workspaceId,
      scriptName,
      `tunnel open error [${parsed.code}]: ${parsed.message}`,
      { hostId },
    );
    return false;
  } finally {
    setPendingTunnel(key, null);
  }
}

/** Closes a **Service**'s public tunnel via `workspace.script.tunnel.close.request`. */
export async function closeServiceTunnel(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  const key = itemKey(workspaceId, scriptName, hostId);
  if (pendingTunnelActionSignal()[key]) return false;
  batch(() => {
    setPendingTunnel(key, "close");
    setTunnelError(key, null);
  });
  try {
    const res = await client.closeWorkspaceScriptTunnel(workspaceId, scriptName);
    if (res.ok) {
      patchTunnelOnEntry(workspaceId, scriptName, res.tunnel ?? null, hostId);
      appendScriptOutput(workspaceId, scriptName, "tunnel closed", { hostId });
      return true;
    }
    const parsed = parseClientError(res.error ?? "Failed to close Service tunnel");
    setTunnelError(key, parsed);
    appendScriptOutput(
      workspaceId,
      scriptName,
      `tunnel close failed [${parsed.code}]: ${parsed.message}`,
      { hostId },
    );
    return false;
  } catch (err) {
    const parsed = parseClientError(err);
    setTunnelError(key, parsed);
    appendScriptOutput(
      workspaceId,
      scriptName,
      `tunnel close error [${parsed.code}]: ${parsed.message}`,
      { hostId },
    );
    return false;
  } finally {
    setPendingTunnel(key, null);
  }
}

/** Resets all in-memory scripts store signals (for isolated tests). */
export function resetScriptsStore(): void {
  loadSeqByKey.clear();
  batch(() => {
    scriptsByKeySignal.set({});
    loadingByKeySignal.set({});
    loadErrorByKeySignal.set({});
    pendingScriptActionSignal.set({});
    pendingTunnelActionSignal.set({});
    scriptActionErrorSignal.set({});
    tunnelActionErrorSignal.set({});
    outputByItemSignal.set({});
  });
}
