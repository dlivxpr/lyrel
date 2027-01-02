/**
 * Synchronized read-only mirror of Rust/Daemon-owned **Workspace script** and
 * **Service** runtime state, driven exclusively by `HostApi.listWorkspaceScripts`
 * and `HostApi.onScriptStatusUpdate`.
 */
import { batch, signal } from "nsh";
import type {
  ScriptOutputUpdateDto,
  ScriptStatusEntryDto,
  ScriptStatusUpdateDto,
} from "lyrel-native";
import { parseClientError, type StructuredClientError } from "../../runtime/errors";
import {
  appendBoundedOutput,
  boundOutputLines,
  EMPTY_OUTPUT,
  itemKey,
  lookupByItem,
  lookupByWorkspace,
  lookupEntriesForWorkspace,
  resolveExistingItemKey,
  wsKey,
  type ScriptOutputPreview,
} from "./output_ring_buffer";
import type { ScriptsHostClient } from "./scripts_rpc_client";

export {
  MAX_SCRIPT_OUTPUT_BYTES,
  MAX_SCRIPT_OUTPUT_LINES,
  type ScriptOutputPreview,
} from "./output_ring_buffer";
export {
  createScriptsHostClient,
  type ScriptsHostClient,
} from "./scripts_rpc_client";

export type ScriptPendingAction = "start" | "stop" | "restart";
export type TunnelPendingAction = "open" | "close";
export type TunnelProviderOption = "cloudflared" | "tailscale-funnel";
export type ServiceHealthSummary = "unhealthy" | "pending" | "healthy" | "idle";

const scriptsByKeySignal = signal<Record<string, ScriptStatusEntryDto[]>>({});
const loadingByKeySignal = signal<Record<string, boolean>>({});
const loadErrorByKeySignal = signal<Record<string, StructuredClientError | null>>({});
const pendingScriptActionSignal = signal<Record<string, ScriptPendingAction | null>>({});
const pendingTunnelActionSignal = signal<Record<string, TunnelPendingAction | null>>({});
const scriptActionErrorSignal = signal<Record<string, StructuredClientError | null>>({});
const tunnelActionErrorSignal = signal<Record<string, StructuredClientError | null>>({});
const outputByItemSignal = signal<Record<string, ScriptOutputPreview>>({});
const outputLoadingByItemSignal = signal<Record<string, boolean>>({});
const outputErrorByItemSignal = signal<Record<string, StructuredClientError | null>>({});

const loadSeqByKey = new Map<string, number>();
const outputSeqByKey = new Map<string, number>();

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

/** Resolves the local preview URL & host label for a running **Service**. */
export function resolveLocalServiceLink(
  entry: ScriptStatusEntryDto,
  hostUrl?: string | null,
): { label: string; url: string } | null {
  if (!isServiceEntry(entry)) return null;
  if (entry.status.toLowerCase() !== "running") return null;
  if (!entry.port || entry.port <= 0) return null;

  let hostname = "localhost";
  if (hostUrl && hostUrl.trim()) {
    try {
      const normalized = hostUrl.trim().replace(/^wss?:/i, "http:");
      const parsed = new URL(normalized);
      const rawHost = parsed.hostname.toLowerCase();
      if (
        rawHost &&
        rawHost !== "127.0.0.1" &&
        rawHost !== "localhost" &&
        rawHost !== "::1" &&
        rawHost !== "[::1]"
      ) {
        hostname = rawHost.includes(":") ? `[${rawHost}]` : rawHost;
      }
    } catch {
      // Keep localhost fallback for non-URL IPC endpoints.
    }
  }

  return {
    label: `${hostname}:${entry.port}`,
    url: `http://${hostname}:${entry.port}`,
  };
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

export function scriptOutputLoading(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): boolean {
  return Boolean(lookupByItem(outputLoadingByItemSignal(), workspaceId, scriptName, hostId));
}

export function scriptOutputError(
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): StructuredClientError | null {
  return lookupByItem(outputErrorByItemSignal(), workspaceId, scriptName, hostId) ?? null;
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
  const next = appendBoundedOutput(current, text, options?.terminalId);
  outputByItemSignal.update((prev) => ({
    ...prev,
    [key]: next,
  }));
}

/** Replaces the bounded output preview with a Daemon ring-buffer snapshot. */
export function setScriptOutputSnapshot(
  workspaceId: string,
  scriptName: string,
  snapshot: { text: string; truncated: boolean },
  options?: { hostId?: string | null; terminalId?: string | null; preserveLocalWhenEmpty?: boolean },
): void {
  const existingMap = outputByItemSignal();
  const key = resolveExistingItemKey(existingMap, workspaceId, scriptName, options?.hostId);
  const current = existingMap[key] ?? EMPTY_OUTPUT;

  if (!snapshot.text && options?.preserveLocalWhenEmpty && current.lines.length > 0) {
    return;
  }

  const bounded = boundOutputLines(snapshot.text, snapshot.truncated);
  outputByItemSignal.update((prev) => ({
    ...prev,
    [key]: {
      lines: bounded.lines,
      truncated: bounded.truncated,
      terminalId: options?.terminalId !== undefined ? options.terminalId : current.terminalId,
    },
  }));
}

/** Applies a streaming `script_output_update` event from `HostApi.onScriptOutputUpdate`. */
export function applyScriptOutputUpdate(event: ScriptOutputUpdateDto): void {
  if (event.text) {
    setScriptOutputSnapshot(
      event.workspaceId,
      event.scriptName,
      { text: event.text, truncated: event.truncated },
      { hostId: event.hostId, preserveLocalWhenEmpty: false },
    );
  } else if (event.chunk) {
    appendScriptOutput(event.workspaceId, event.scriptName, event.chunk, {
      hostId: event.hostId,
    });
  }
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
export function applyScriptStatusUpdate(event: ScriptStatusUpdateDto): string[] {
  const key = wsKey(event.workspaceId, event.hostId);
  const previous = scriptsByKeySignal()[key] ?? [];
  const prevByName = new Map(previous.map((item) => [item.name, item]));
  const changedNames: string[] = [];

  batch(() => {
    scriptsByKeySignal.update((prev) => ({
      ...prev,
      [key]: [...event.scripts],
    }));
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: null }));
  });

  for (const nextEntry of event.scripts) {
    const prevEntry = prevByName.get(nextEntry.name);
    if (!prevEntry || prevEntry.status !== nextEntry.status) {
      changedNames.push(nextEntry.name);
    }
    const line = summarizeStatusChange(prevEntry, nextEntry);
    if (line) {
      appendScriptOutput(event.workspaceId, nextEntry.name, line, { hostId: event.hostId });
    }
  }
  return changedNames;
}

/** Fetches the latest Daemon ring-buffer output snapshot for a script or service. */
export async function loadWorkspaceScriptOutput(
  client: ScriptsHostClient,
  workspaceId: string,
  scriptName: string,
  hostId?: string | null,
): Promise<boolean> {
  if (!client.getWorkspaceScriptOutput || client.isDisposed?.()) return false;
  const key = itemKey(workspaceId, scriptName, hostId);
  const seq = (outputSeqByKey.get(key) ?? 0) + 1;
  outputSeqByKey.set(key, seq);

  batch(() => {
    outputLoadingByItemSignal.update((prev) => ({ ...prev, [key]: true }));
    outputErrorByItemSignal.update((prev) => ({ ...prev, [key]: null }));
  });

  try {
    const snap = await client.getWorkspaceScriptOutput(workspaceId, scriptName);
    if (outputSeqByKey.get(key) !== seq || client.isDisposed?.()) return false;
    setScriptOutputSnapshot(
      workspaceId,
      scriptName,
      { text: snap.text, truncated: snap.truncated },
      { hostId, preserveLocalWhenEmpty: true },
    );
    return true;
  } catch (err) {
    if (outputSeqByKey.get(key) !== seq || client.isDisposed?.()) return false;
    outputErrorByItemSignal.update((prev) => ({ ...prev, [key]: parseClientError(err) }));
    return false;
  } finally {
    if (outputSeqByKey.get(key) === seq) {
      outputLoadingByItemSignal.update((prev) => ({ ...prev, [key]: false }));
    }
  }
}

/** Subscribes to live `script_status_update` & `script_output_update` events. */
export function subscribeWorkspaceScripts(
  client: ScriptsHostClient,
  workspaceId: string,
): () => void {
  if (client.isDisposed?.()) return () => {};
  let unsubscribed = false;
  const unsubStatus = client.onScriptStatusUpdate(workspaceId, (event) => {
    if (unsubscribed || client.isDisposed?.()) return;
    const changed = applyScriptStatusUpdate(event);
    if (
      client.getWorkspaceScriptOutput &&
      changed.length > 0 &&
      !unsubscribed &&
      !client.isDisposed?.()
    ) {
      for (const scriptName of changed) {
        void loadWorkspaceScriptOutput(client, event.workspaceId, scriptName, event.hostId);
      }
    }
  });
  const unsubOutput = client.onScriptOutputUpdate
    ? client.onScriptOutputUpdate(workspaceId, (event) => {
        if (!unsubscribed && !client.isDisposed?.()) {
          applyScriptOutputUpdate(event);
        }
      })
    : null;
  return () => {
    unsubscribed = true;
    unsubStatus();
    unsubOutput?.();
  };
}

/** Fetches the latest `ScriptStatusEntryDto[]` snapshot for a **Workspace**. */
export async function loadWorkspaceScripts(
  client: ScriptsHostClient,
  workspaceId: string,
  hostId?: string | null,
): Promise<boolean> {
  if (client.isDisposed?.()) return false;
  const key = wsKey(workspaceId, hostId);
  const seq = (loadSeqByKey.get(key) ?? 0) + 1;
  loadSeqByKey.set(key, seq);

  batch(() => {
    loadingByKeySignal.update((prev) => ({ ...prev, [key]: true }));
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: null }));
  });

  try {
    const entries = await client.listWorkspaceScripts(workspaceId);
    if (loadSeqByKey.get(key) !== seq || client.isDisposed?.()) return false;
    scriptsByKeySignal.update((prev) => ({ ...prev, [key]: [...entries] }));
    return true;
  } catch (err) {
    if (loadSeqByKey.get(key) !== seq || client.isDisposed?.()) return false;
    const parsed = parseClientError(err);
    loadErrorByKeySignal.update((prev) => ({ ...prev, [key]: parsed }));
    return false;
  } finally {
    if (loadSeqByKey.get(key) === seq) {
      loadingByKeySignal.update((prev) => ({ ...prev, [key]: false }));
    }
  }
}

function setPendingScript(key: string, action: ScriptPendingAction | null): void {
  pendingScriptActionSignal.update((prev) => ({ ...prev, [key]: action }));
}

function setScriptError(key: string, error: StructuredClientError | null): void {
  scriptActionErrorSignal.update((prev) => ({ ...prev, [key]: error }));
}

function setPendingTunnel(key: string, action: TunnelPendingAction | null): void {
  pendingTunnelActionSignal.update((prev) => ({ ...prev, [key]: action }));
}

function setTunnelError(key: string, error: StructuredClientError | null): void {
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
  if (client.getWorkspaceScriptOutput) {
    void loadWorkspaceScriptOutput(client, workspaceId, scriptName, hostId);
  }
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
  if (client.getWorkspaceScriptOutput) {
    void loadWorkspaceScriptOutput(client, workspaceId, scriptName, hostId);
  }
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
  outputSeqByKey.clear();
  batch(() => {
    scriptsByKeySignal.set({});
    loadingByKeySignal.set({});
    loadErrorByKeySignal.set({});
    pendingScriptActionSignal.set({});
    pendingTunnelActionSignal.set({});
    scriptActionErrorSignal.set({});
    tunnelActionErrorSignal.set({});
    outputByItemSignal.set({});
    outputLoadingByItemSignal.set({});
    outputErrorByItemSignal.set({});
  });
}
